#!/usr/bin/env python3
"""Check the skills of a recmcp build against the program itself.

    scripts/check-skills.py [RECMCP]    (default: debug/recmcp in cargo's target folder)

Everything is read through the program's own MCP answers, so what is checked is
what is packed in it:
  - skills/list and resources/read agree (size, SHA-256, frontmatter, name);
  - every tool call written as `tool(argument=value, ...)` names a tool of
    tools/list, arguments it takes, and a value its enum allows;
  - every word with an underscore in a code span is a tool, an argument or an
    event;
  - every command line (`recipe ...`, `recab ...`, `recmcp ...`, with or
    without sudo) names a subcommand and options that the program's --help has.
    recipe, recab, recupdate and recagent come from $RECIPE_BIN, $RECAB_BIN,
    $RECUPDATE_BIN and $RECAGENT_BIN or the path; where
    they are not there their lines are skipped, and the output says so.
"""
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile

META = {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientCapabilities": {},
}
problems = []


def bad(skill, text):
    problems.append(f"{skill}: {text}")


# The skills and tools differ with the firewall and with KDE Plasma: any file
# stands in for recfirewall, a path with nothing there is firewalld, and a
# temporary directory with plasma-apply-lookandfeel stands in for KDE Plasma 6.
firewall = None
kde_dir = None
tmp_kde_dir = None


def ask(binary, home, methods):
    lines = [
        json.dumps({"jsonrpc": "2.0", "id": i, "method": m, "params": {**p, "_meta": META}})
        for i, (m, p) in enumerate(methods)
    ]
    # `rules` is offered only where there is a recagent, `login_page_*` where
    # there is reclogin-page, and `kde_*` / `kde-personalization` where KDE
    # Plasma 6 is installed. Nothing is called here, so stand-ins suffice.
    env = {
        "PATH": os.environ["PATH"],
        "HOME": home,
        "RECAGENT_BIN": binary,
        "RECLOGIN_PAGE_BIN": binary,
        "RECMCP_RECFIREWALL": firewall or binary,
        "RECMCP_KDE_BIN_DIR": kde_dir or "/nonexistent",
    }
    out = subprocess.run(
        [binary, "--dev"], input="\n".join(lines) + "\n", capture_output=True, text=True, env=env, timeout=60
    ).stdout
    answers = {}
    for line in out.splitlines():
        message = json.loads(line)
        answers[message["id"]] = message
    return [answers[i] for i in range(len(methods))]


def frontmatter(text, folder="-"):
    """The frontmatter as src/skills.rs reads it (`key: value` lines), refused
    where YAML would read it differently: a value with ": " or " #" in it, or
    one that begins with a character YAML gives a meaning."""
    if not text.startswith("---\n") or "\n---\n" not in text[4:]:
        bad(folder, "the file does not begin with a frontmatter between two lines of ---")
        return {}
    head, _, _ = text[4:].partition("\n---\n")
    fields = {}
    for line in head.splitlines():
        found = re.fullmatch(r"([A-Za-z][A-Za-z0-9_-]*): (\S.*)", line)
        if not found:
            bad(folder, f"frontmatter line `{line}` is not `key: value`")
            continue
        key, value = found.groups()
        if ": " in value or " #" in value or value.endswith(":"):
            bad(folder, f"frontmatter `{key}` has `: ` or ` #` in it, which YAML reads as more than text")
        if value[0] in "-?:,[]{}#&*!|>'\"%@`":
            bad(folder, f"frontmatter `{key}` begins with a character YAML gives a meaning")
        fields[key] = value
    return fields


def spans(text):
    """The code spans and the lines of the fenced shell blocks."""
    found = []
    in_fence = None
    for line in text.splitlines():
        if line.startswith("```"):
            in_fence = None if in_fence is not None else line[3:].strip()
            continue
        if in_fence is not None:
            if in_fence in ("", "sh", "bash", "shell"):
                found.append(("line", line.strip()))
            continue
        for span in re.findall(r"`([^`]+)`", line):
            found.append(("span", span))
    return found


def split_arguments(text):
    parts, depth, quote, current = [], 0, None, ""
    for char in text:
        if quote:
            current += char
            if char == quote:
                quote = None
        elif char in "\"'":
            quote = char
            current += char
        elif char in "([{":
            depth += 1
            current += char
        elif char in ")]}":
            depth -= 1
            current += char
        elif char == "," and depth == 0:
            parts.append(current.strip())
            current = ""
        else:
            current += char
    if current.strip():
        parts.append(current.strip())
    return parts


help_cache = {}


def help_of(program, words):
    key = (program, tuple(words))
    if key not in help_cache:
        run = subprocess.run([program, *words, "--help"], capture_output=True, text=True, timeout=30)
        help_cache[key] = run.stdout + run.stderr if run.returncode == 0 else None
    return help_cache[key]


def check_command(skill, line, programs):
    words = line.split()
    if words and words[0] == "sudo":
        words = words[1:]
    if not words or words[0] not in ("recipe", "recab", "recupdate", "recagent", "recmcp"):
        return
    program = programs.get(words[0])
    if program is None:
        skipped.add(words[0])
        return
    # Global options may come before the subcommand (`recipe --system recover`).
    after = words[1:]
    while after and after[0].startswith("--"):
        after = after[1:]
    subs = []
    for word in after:
        if re.fullmatch(r"[a-z][a-z-]*", word):
            subs.append(word)
        else:
            break
    # The first word must be a subcommand; later ones may be arguments.
    while subs and help_of(program, subs) is None:
        subs.pop()
    if after and re.fullmatch(r"[a-z][a-z-]*", after[0]) and not subs:
        bad(skill, f"`{line}`: `{words[0]} {after[0]}` is no command there")
        return
    text = help_of(program, subs) or ""
    for word in words[1:]:
        if word.startswith("--"):
            flag = word.split("=")[0]
            if not re.search(re.escape(flag) + r"(?![\w-])", text):
                bad(skill, f"`{line}`: {words[0]} {' '.join(subs)} has no option {flag}")


skipped = set()
tools_of_the_build = set()


def literal(value):
    value = value.strip()
    if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
        return value[1:-1]
    return None


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    target = os.environ.get("CARGO_TARGET_DIR") or json.loads(
        subprocess.run(
            ["cargo", "metadata", "--no-deps", "--format-version", "1"],
            capture_output=True, text=True, check=True, cwd=here,
        ).stdout
    )["target_directory"]
    binary = sys.argv[1] if len(sys.argv) > 1 else os.path.join(target, "debug", "recmcp")
    home = tempfile.mkdtemp(prefix="recmcp-skills-")
    listed, tools_answer, events_answer = ask(binary, home, [("skills/list", {}), ("tools/list", {}), ("events/list", {})])
    skills = listed["result"]["skills"]
    if not skills:
        bad("-", "skills/list is empty")
    tools = {tool["name"]: tool for tool in tools_answer["result"]["tools"]}
    tools_of_the_build.update(tools)
    words = set(tools)
    for tool in tools.values():
        words |= set(tool["inputSchema"].get("properties", {}))
    for event in events_answer.get("result", {}).get("events", []):
        words.add(event["name"])
        words |= set(event["inputSchema"].get("properties", {}))
        words |= set(event["payloadSchema"].get("properties", {}))
    # A computer with one root offers no `root_fell_back`, but the skills may
    # name it: the events' own words are read from their source.
    source = os.path.join(here, "..", "src", "events.rs")
    if os.path.exists(source):
        words |= set(re.findall(r'"([a-z]+(?:_[a-z]+)+)"', open(source).read()))
    programs = {"recmcp": binary}
    for name in ("recipe", "recab", "recupdate", "recagent"):
        found = os.environ.get(name.upper() + "_BIN") or shutil.which(name)
        if found:
            programs[name] = found
    reads = ask(binary, home, [("resources/read", {"uri": skill["uri"]}) for skill in skills])
    names = set()
    for skill, read in zip(skills, reads):
        folder = skill["uri"].split("://", 1)[1].split("/")[0]
        if "result" not in read:
            bad(folder, f"resources/read failed: {read.get('error')}")
            continue
        text = read["result"]["contents"][0]["text"]
        data = text.encode()
        (manifest,) = skill["resources"]
        if manifest["size"] != len(data) or manifest["digest"] != "sha256:" + hashlib.sha256(data).hexdigest():
            bad(folder, "size or digest of the manifest is not that of the file")
        head = frontmatter(text, folder)
        if head != skill["frontmatter"]:
            bad(folder, "frontmatter of the entry is not that of the file")
        if head.get("name") != folder:
            bad(folder, f"name `{head.get('name')}` is not the folder's")
        if not re.fullmatch(r"[a-z0-9]+(-[a-z0-9]+)*", folder) or len(folder) > 64:
            bad(folder, "name breaks the Agent Skills rules")
        if not 0 < len(head.get("description", "")) <= 1024:
            bad(folder, "description must be 1 to 1024 characters")
        if folder in names:
            bad(folder, "name twice")
        names.add(folder)
        for kind, span in spans(text):
            call = re.fullmatch(r"([a-z][a-z_]*)\((.*)\)", span, re.S)
            if kind == "span" and call:
                name, arguments = call.groups()
                if name not in tools:
                    bad(folder, f"`{span}`: no tool `{name}`")
                    continue
                schema = tools[name]["inputSchema"].get("properties", {})
                for argument in split_arguments(arguments):
                    key, _, value = argument.partition("=")
                    key = key.strip()
                    if not value:
                        bad(folder, f"`{span}`: `{argument}` is no argument=value")
                    elif key not in schema:
                        bad(folder, f"`{span}`: tool `{name}` takes no `{key}`")
                    else:
                        wanted = schema[key].get("enum")
                        text_value = literal(value)
                        if wanted and text_value is not None and text_value not in wanted:
                            bad(folder, f"`{span}`: `{key}` is one of {wanted}, not `{text_value}`")
                continue
            if kind == "line" or re.match(r"(sudo )?(recipe|recab|recupdate|recagent|recmcp) ", span):
                check_command(folder, span, programs)
            if kind == "span":
                for word in re.findall(r"\b[a-z]+_[a-z_]+\b", span):
                    if word not in words:
                        bad(folder, f"`{span}`: `{word}` is no tool, argument or event here")
    for name in sorted(skipped):
        print(f"skipped: {name} is not here ($ {name.upper()}_BIN or the path), so its command lines were not checked")
    if problems:
        print("\n".join(problems))
        sys.exit(1)
    with_ = "firewalld" if firewall else "recfirewall"
    with_kde = "with KDE" if kde_dir and kde_dir != "/nonexistent" else "without KDE"
    print(f"{len(skills)} skills checked against {binary}, with {with_}, {with_kde}")


def check_kde_visibility(binary):
    home = tempfile.mkdtemp(prefix="recmcp-kde-check-")
    try:
        listed, tools_answer, prompts_answer, resources_answer, disc = ask(
            binary,
            home,
            [
                ("skills/list", {}),
                ("tools/list", {}),
                ("prompts/list", {}),
                ("resources/list", {}),
                ("server/discover", {}),
            ],
        )
        skill_uris = [s["uri"] for s in listed["result"]["skills"]]
        tool_names = [t["name"] for t in tools_answer["result"]["tools"]]
        prompt_names = [p["name"] for p in prompts_answer["result"]["prompts"]]
        res_uris = [r["uri"] for r in resources_answer["result"]["resources"]]
        instructions = disc["result"].get("instructions", "")
        has_kde = bool(kde_dir and kde_dir != "/nonexistent")
        kde_tools = [t for t in tool_names if t.startswith("kde_")]
        if has_kde:
            if "skill://kde-personalization/SKILL.md" not in skill_uris:
                bad("kde", "missing kde-personalization skill when KDE is present")
            if "kde-personalization" not in prompt_names:
                bad("kde", "missing kde-personalization prompt when KDE is present")
            if "skill://kde-personalization/SKILL.md" not in res_uris:
                bad("kde", "missing kde-personalization resource when KDE is present")
            if len(kde_tools) != 11:
                bad("kde", f"expected 11 kde_* tools when KDE is present, got {kde_tools}")
            if "kde_look" not in instructions:
                bad("kde", "missing KDE bullet in instructions when KDE is present")
            if len(instructions.encode()) > 2048:
                bad("kde", f"instructions exceeded 2048 bytes ({len(instructions.encode())})")
        else:
            if kde_tools:
                bad("kde", f"kde_* tools leaked when KDE is absent: {kde_tools}")
            if any("kde" in u for u in skill_uris):
                bad("kde", f"kde skill leaked when KDE is absent: {skill_uris}")
            if any("kde" in p for p in prompt_names):
                bad("kde", f"kde prompt leaked when KDE is absent: {prompt_names}")
            if any("kde" in r for r in res_uris):
                bad("kde", f"kde resource leaked when KDE is absent: {res_uris}")
            if "kde plasma" in instructions.lower() or "kde_" in instructions:
                bad("kde", "KDE instructions bullet leaked when KDE is absent")
        if problems:
            print("\n".join(problems))
            sys.exit(1)
    finally:
        shutil.rmtree(home, ignore_errors=True)


main()
# A container's build knows neither firewall nor KDE Plasma.
if "system" in tools_of_the_build:
    binary = sys.argv[1] if len(sys.argv) > 1 else os.path.join(
        os.environ.get("CARGO_TARGET_DIR") or json.loads(
            subprocess.run(
                ["cargo", "metadata", "--no-deps", "--format-version", "1"],
                capture_output=True, text=True, check=True,
                cwd=os.path.dirname(os.path.abspath(__file__)),
            ).stdout
        )["target_directory"],
        "debug",
        "recmcp",
    )
    kde_dir = "/nonexistent"
    check_kde_visibility(binary)
    firewall = "/nonexistent"
    main()
    firewall = None
    tmp_kde_dir = tempfile.mkdtemp(prefix="recmcp-mock-kde-")
    try:
        marker = os.path.join(tmp_kde_dir, "plasma-apply-lookandfeel")
        open(marker, "w").close()
        os.chmod(marker, 0o755)
        kde_dir = tmp_kde_dir
        main()
        check_kde_visibility(binary)
    finally:
        shutil.rmtree(tmp_kde_dir, ignore_errors=True)
