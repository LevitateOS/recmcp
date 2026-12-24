//! `rules`: the rules of recagent, which starts an agent by itself when
//! something happens on this computer. recmcp keeps nothing of them: it calls
//! recagent and passes its answer on, and recagent decides and refuses.
//!
//! A rule is power for later, so adding, trying and turning on need root. That
//! is `sudo -n`, which works inside a mark, where nobody is asked (the
//! superproject's `docs/ai-accounts.md`, section 14). It goes neither through
//! the root helper nor through recmcp's levels, and no password is asked for or
//! taken. Where sudo says no, the answer is the command for a terminal.

use super::{args, bad, context, refused, reply, word, Args, Caller, Doc, Out};
use crate::ask::quoted;
use crate::grant::root_alone;
use crate::ops::{self, system::unit_name};
use crate::run::utc;
use crate::{account, clean};
use serde_json::{json, Map, Value};
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::thread;
use std::time::{Duration, Instant};

/// How long one call of recagent may take.
const PATIENCE: Duration = Duration::from_secs(20);
/// How much of what it says is read.
const LONGEST_SAID: u64 = 1024 * 1024;
/// recagent takes no longer instructions.
const LONGEST_INSTRUCTIONS: usize = 16 * 1024;
/// A command for a terminal that is longer than this is not written out with
/// its instructions: a refusal that is cut would give half a command.
const LONGEST_COMMAND: usize = 6 * 1024;
/// recagent's limits: the longest run and pause in minutes, and the starts in 24 hours.
pub(super) const LONGEST_MINUTES: u64 = 240;
pub(super) const PAUSE_MINUTES: u64 = 1440;
pub(super) const PER_DAY: u64 = 24;
/// How many rules one answer names.
const MOST_RULES: usize = 20;

const WHAT: [&str; 6] = ["add", "show", "try", "remove", "off", "on"];
pub(super) const EVENTS: [&str; 4] = [
    "service_failed",
    "disk_nearly_full",
    "release_available",
    "root_fell_back",
];
pub(super) const AGENTS: [&str; 3] = ["claude", "codex", "opencode"];
/// The arguments that only `add` takes.
const OF_A_RULE: [&str; 10] = [
    "event",
    "service",
    "mount",
    "agent",
    "command",
    "instructions",
    "may",
    "longest_minutes",
    "pause_minutes",
    "per_day",
];

/// A new rule, checked for its shape. What is allowed is recagent's to say.
struct Rule<'a> {
    /// The words after `rules add NAME`, without `--json` and the command.
    options: Vec<String>,
    command: Vec<String>,
    instructions: &'a str,
    fix: bool,
    /// The one service or mount it is for.
    only: Option<String>,
    event: &'a str,
}

pub(super) fn rules(arguments: &Value, caller: &Caller) -> Out {
    let mut allowed = vec!["what", "name"];
    allowed.extend(OF_A_RULE);
    let given = args(arguments, "rules", &allowed)?;
    let what = given.need("what")?;
    if !WHAT.contains(&what) {
        return Err(bad(format!("`what` is one of: {}.", WHAT.join(", "))));
    }
    if what != "add" {
        if let Some(extra) = OF_A_RULE
            .iter()
            .find(|key| given.0.get(**key).is_some_and(|value| !value.is_null()))
        {
            return Err(bad(format!("`{extra}` goes with `what` `add` only.")));
        }
    }
    let name = given.text("name")?;
    if let Some(name) = name {
        let plain = |each: char| each.is_ascii_alphanumeric() || each == '-' || each == '_';
        if name.is_empty() || name.len() > 40 || name.starts_with('-') || !name.chars().all(plain) {
            return Err(bad(
                "`name` is up to 40 letters, digits, `-` and `_`, and does not start with `-`.",
            ));
        }
    }
    let need_name = || name.ok_or_else(|| bad(format!("`what` `{what}` needs a `name`.")));
    match what {
        "add" => {
            let name = need_name()?;
            add(caller, name, rule(&given)?)
        }
        "show" => show(caller, name),
        "try" => {
            let name = need_name()?;
            plain_answer(caller, what, &["try", name], true)
        }
        "remove" => {
            let name = need_name()?;
            plain_answer(caller, what, &["remove", name], false)
        }
        _ => {
            if name.is_some() {
                return Err(bad(format!(
                    "`what` `{what}` is for all rules and takes no `name`."
                )));
            }
            plain_answer(caller, what, &[what], what == "on")
        }
    }
}

fn rule<'a>(given: &'a Args<'_>) -> Result<Rule<'a>, crate::ask::Stop> {
    let event = given.need("event")?;
    if !EVENTS.contains(&event) {
        return Err(bad(format!("`event` is one of: {}.", EVENTS.join(", "))));
    }
    let mut options = vec!["--event".to_string(), event.to_string()];
    let mut only = None;
    if let Some(service) = given.text("service")? {
        if event != "service_failed" {
            return Err(bad("`service` goes with the event `service_failed` only."));
        }
        if !unit_name(service) || service.starts_with('-') {
            return Err(bad("`service` must be the name of a service, such as `sshd`."));
        }
        options.extend(["--service".to_string(), service.to_string()]);
        only = Some(format!("the service {service}"));
    }
    if let Some(mount) = given.text("mount")? {
        if event != "disk_nearly_full" {
            return Err(bad("`mount` goes with the event `disk_nearly_full` only."));
        }
        if !mount.starts_with('/') || mount.len() > 4096 || clean::plain(mount) != mount || mount.contains('\n') {
            return Err(bad("`mount` must be where a disk is mounted, such as `/home`."));
        }
        options.extend(["--mount".to_string(), mount.to_string()]);
        only = Some(format!("the disk at {}", word(mount, 200)));
    }
    let agent = given.text("agent")?;
    let command = match given.0.get("command") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => value
            .as_array()
            .filter(|list| !list.is_empty() && list.len() <= 64)
            .and_then(|list| {
                list.iter()
                    .map(|each| {
                        each.as_str()
                            .filter(|each| each.len() <= 4096 && clean::plain(each) == *each)
                            .map(str::to_string)
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .filter(|list| !list[0].is_empty())
            .ok_or_else(|| {
                bad("`command` must be a list of texts, the program first, without characters nobody can see.")
            })?,
    };
    match (agent, command.is_empty()) {
        (Some(agent), true) => {
            if !AGENTS.contains(&agent) {
                return Err(bad(format!(
                    "`agent` is one of: {}. Another program goes in `command`.",
                    AGENTS.join(", ")
                )));
            }
            options.extend(["--agent".to_string(), agent.to_string()]);
        }
        (None, false) => {}
        _ => return Err(bad("A rule takes `agent` or `command`: one of the two.")),
    }
    let may = given.text("may")?;
    if let Some(may) = may {
        if may != "look" && may != "fix" {
            return Err(bad("`may` is `look` or `fix`."));
        }
        options.extend(["--may".to_string(), may.to_string()]);
    }
    for (key, option, most) in [
        ("longest_minutes", "--longest", LONGEST_MINUTES),
        ("pause_minutes", "--pause", PAUSE_MINUTES),
        ("per_day", "--per-day", PER_DAY),
    ] {
        if let Some(number) = given.number(key, 1, most)? {
            options.extend([option.to_string(), number.to_string()]);
        }
    }
    let instructions = given.need("instructions")?;
    if instructions.trim().is_empty() {
        return Err(bad("`instructions` is empty: say what the agent is to do."));
    }
    if instructions.len() > LONGEST_INSTRUCTIONS {
        return Err(bad(format!(
            "`instructions` has {} bytes, and {LONGEST_INSTRUCTIONS} fit. Say it shorter.",
            instructions.len()
        )));
    }
    // What the person reads must be what the agent gets.
    if clean::plain(instructions) != instructions {
        return Err(bad(
            "`instructions` holds characters nobody can see, or line ends that are not plain. Write it in plain text.",
        ));
    }
    Ok(Rule {
        options,
        command,
        instructions,
        fix: may == Some("fix"),
        only,
        event,
    })
}

// ------------------------------------------------------------------- the calls

/// What recagent answered with `--json`.
struct Answered(Map<String, Value>);

impl Answered {
    fn text(&self) -> &str {
        self.0.get("text").and_then(Value::as_str).unwrap_or_default()
    }
}

enum Trouble {
    /// sudo wanted a password, or does not let this account.
    Sudo(String),
    Other(crate::ask::Stop),
}

/// Whether the tool is there to offer: there is a recagent it would run. Looked
/// at once, when the server starts.
pub(super) fn offered() -> bool {
    static THERE: OnceLock<bool> = OnceLock::new();
    *THERE.get_or_init(|| program().is_ok())
}

/// The recagent to call: only one that root alone decides about, because sudo
/// runs it as root. With `--dev`, `RECAGENT_BIN` names a stand-in.
fn program() -> Result<PathBuf, crate::ask::Stop> {
    let missing = || {
        refused(
            "recagent is no longer on this computer, so no rules can be made, shown or run. It is the program that starts an agent by itself, and it was here when this server started. A chat program that takes MCP events can still be told of them while it runs.",
        )
    };
    if let Some(named) = crate::recagent_stand_in() {
        return if named.is_file() {
            Ok(named.to_path_buf())
        } else {
            Err(missing())
        };
    }
    let path = std::env::var_os("PATH").unwrap_or_else(|| OsString::from("/usr/bin"));
    let mut not_roots = None;
    for folder in std::env::split_paths(&path) {
        let found = folder.join("recagent");
        if !found.is_file() {
            continue;
        }
        match root_alone(&found) {
            Ok(real) => return Ok(real),
            Err(why) => not_roots = not_roots.or(Some((found, why))),
        }
    }
    Err(match not_roots {
        Some((found, why)) => refused(format!(
            "{} is not used, because not only root decides what it is: {why}. recagent is run as root, so it must be installed for the whole system.",
            found.display()
        )),
        None => missing(),
    })
}

/// `recagent rules WORDS... --json [-- COMMAND...]`, the instructions on
/// standard input, so that no list of processes shows them.
fn call(
    caller: &Caller,
    words: &[&str],
    command: &[String],
    input: &str,
    as_root: bool,
) -> Result<Answered, Trouble> {
    let program = program().map_err(Trouble::Other)?;
    let mut argv: Vec<OsString> = Vec::new();
    if as_root {
        let sudo = context(caller)
            .named("SUDO")
            .unwrap_or_else(|| PathBuf::from(ops::tool("sudo")));
        argv.extend([sudo.into_os_string(), "-n".into(), "--".into()]);
    }
    argv.push(program.into_os_string());
    argv.push("rules".into());
    argv.extend(words.iter().map(OsString::from));
    argv.push("--json".into());
    if !command.is_empty() {
        argv.push("--".into());
        argv.extend(command.iter().map(OsString::from));
    }
    let broke = |why: String| {
        Trouble::Other(super::failed(format!(
            "recagent could not be asked: {why}."
        )))
    };
    let ran = run(&argv, input).map_err(|error| broke(error.to_string()))?;
    let Some((ok, out, errors)) = ran else {
        return Err(Trouble::Other(super::failed(format!(
            "recagent did not answer within {} seconds and was stopped. Whether it was done is not known: `rules` with `what` `show` says.",
            PATIENCE.as_secs()
        ))));
    };
    let answer = serde_json::from_str::<Value>(out.trim())
        .ok()
        .and_then(|value| match value {
            Value::Object(map) if map.get("ok").is_some_and(Value::is_boolean) => {
                Some(Answered(map))
            }
            _ => None,
        });
    match answer {
        Some(answer) if ok && answer.0["ok"] == true => Ok(answer),
        Some(answer) => Err(Trouble::Other(refused(clean::quoted(
            "recagent",
            answer.text(),
            2_000,
        )))),
        // sudo's own words come before the program it would have run.
        None if as_root && sudo_said_no(&errors) => Err(Trouble::Sudo(word(errors.trim(), 200))),
        None => Err(Trouble::Other(super::failed(format!(
            "recagent gave no answer this program can read.\n{}",
            clean::quoted("recagent", &format!("{out}\n{errors}"), 1_000)
        )))),
    }
}

fn sudo_said_no(errors: &str) -> bool {
    errors.lines().any(|line| {
        line.starts_with("sudo:")
            || line.starts_with("sudo-rs:")
            || line.starts_with("Sorry, ")
            || line.contains("is not in the sudoers file")
    })
}

/// A file in memory, so that nothing waits for a pipe to be read: recagent runs
/// as root under sudo, and this program cannot kill it.
fn scratch() -> io::Result<File> {
    let file = unsafe { libc::memfd_create(c"recmcp-recagent".as_ptr(), libc::MFD_CLOEXEC) };
    if file < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(file) })
}

/// Run it: whether it ended well, and what it said. None when it took too long.
fn run(argv: &[OsString], input: &str) -> io::Result<Option<(bool, String, String)>> {
    let mut given = scratch()?;
    given.write_all(input.as_bytes())?;
    given.rewind()?;
    let (mut out, mut errors) = (scratch()?, scratch()?);
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(Path::new("/"))
        .env("LC_ALL", "C")
        .stdin(Stdio::from(given))
        .stdout(out.try_clone()?)
        .stderr(errors.try_clone()?)
        .process_group(0)
        .spawn()?;
    let until = Instant::now() + PATIENCE;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= until {
            // sudo passes this on to what it runs; then whatever is left.
            unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
            thread::sleep(Duration::from_secs(1));
            unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
            let _ = child.try_wait();
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(20));
    };
    let read = |file: &mut File| -> io::Result<String> {
        file.rewind()?;
        let mut said = Vec::new();
        file.take(LONGEST_SAID).read_to_end(&mut said)?;
        Ok(String::from_utf8_lossy(&said).into_owned())
    };
    Ok(Some((status.success(), read(&mut out)?, read(&mut errors)?)))
}

// ----------------------------------------------------------------- the answers

/// The refusal where sudo said no: what is typed instead, by the person, or for
/// an account that is no administrator, by one who is.
fn for_a_terminal(why: &str, command: &str, account: Option<&str>) -> crate::ask::Stop {
    refused(match account {
        None => format!(
            "Nothing was done. This needs root, and sudo asks for a password here ({why}). In an AI started with `recagent run` it does not. The person can do it in a terminal:\n\n{command}"
        ),
        Some(name) => format!(
            "Nothing was done. This needs root, and sudo did not give it ({why}). The account {} is no administrator, so an administrator runs this in a terminal:\n\n{command}",
            word(name, 100)
        ),
    })
}

/// ` --user NAME`, for a command that an administrator runs for another account.
fn for_user(account: Option<&str>) -> String {
    account.map_or_else(String::new, |name| format!(" --user {}", quoted(name)))
}

fn plain_answer(caller: &Caller, what: &str, words: &[&str], as_root: bool) -> Out {
    let answer = match call(caller, words, &[], "", as_root) {
        Ok(answer) => answer,
        Err(Trouble::Other(stop)) => return Err(stop),
        Err(Trouble::Sudo(why)) => {
            let account = account::no_administrator();
            let account = account.as_deref();
            let command = crate::host::as_admin(&format!("recagent rules {}{}", words.join(" "), for_user(account)));
            return Err(for_a_terminal(&why, &command, account));
        }
    };
    let mut doc = Doc::new();
    doc.quoted("recagent", answer.text(), 2_000);
    if what == "try" {
        doc.line("The run was accepted; it has not ended. `rules` with `what` `show` says where the rule stands.");
    }
    reply(doc, json!({ "what": what }))
}

/// The command for a terminal that adds a rule.
fn add_command(name: &str, rule: &Rule, account: Option<&str>) -> String {
    let mut line = crate::host::as_admin(&format!("recagent rules add {}", quoted(name)));
    for each in &rule.options {
        line.push(' ');
        line.push_str(&quoted(each));
    }
    // Before `--`: what follows that is the agent's command.
    line.push_str(&for_user(account));
    if !rule.command.is_empty() {
        line.push_str(" --");
        for each in &rule.command {
            line.push(' ');
            line.push_str(&quoted(each));
        }
    }
    // A line of the instructions must not end them early.
    let mut end = "RULE".to_string();
    while rule.instructions.lines().any(|each| each == end) {
        end.push('_');
    }
    let text = rule.instructions.trim_end_matches('\n');
    let whole = format!("{line} <<'{end}'\n{text}\n{end}");
    if whole.len() <= LONGEST_COMMAND {
        whole
    } else {
        format!("{line} < FILE\n\nFILE is a file with the instructions; they are too long to be written out here.")
    }
}

fn add(caller: &Caller, name: &str, rule: Rule) -> Out {
    let mut words = vec!["add", name];
    words.extend(rule.options.iter().map(String::as_str));
    let answer = match call(caller, &words, &rule.command, rule.instructions, true) {
        Ok(answer) => answer,
        Err(Trouble::Other(stop)) => return Err(stop),
        Err(Trouble::Sudo(why)) => {
            let account = account::no_administrator();
            let account = account.as_deref();
            return Err(for_a_terminal(&why, &add_command(name, &rule, account), account));
        }
    };
    let mut doc = Doc::new();
    doc.quoted("recagent", answer.text(), 2_000);
    // recagent's own words warn about `fix` and name the way to messages.
    if rule.fix {
        match &rule.only {
            Some(only) => {
                doc.line(format!("It is for {only} only. That one filter keeps the risk small."));
            }
            None if matches!(rule.event, "service_failed" | "disk_nearly_full") => {
                doc.line("It has no filter: every such event wakes it. Naming one `service` or `mount` keeps the risk small.");
            }
            None => {
                doc.line("This event takes no filter: every one of them wakes it.");
            }
        }
    }
    reply(doc, json!({ "what": "add" }))
}

fn show(caller: &Caller, name: Option<&str>) -> Out {
    let words: Vec<&str> = match name {
        Some(name) => vec!["show", name],
        None => vec!["list"],
    };
    let answer = match call(caller, &words, &[], "", false) {
        Ok(answer) => answer,
        Err(Trouble::Other(stop)) => return Err(stop),
        Err(Trouble::Sudo(why)) => return Err(refused(why)),
    };
    let flag = |key: &str| answer.0.get(key).and_then(Value::as_bool);
    let (on, stopped) = (flag("on"), flag("stopped"));
    let listed: &[Value] = answer
        .0
        .get("rules")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    let mut doc = Doc::new();
    // Its words are empty unless it has something to say, as that the AI is stopped.
    if !answer.text().trim().is_empty() {
        doc.quoted("recagent", answer.text(), 1_000);
    }
    if on == Some(false) {
        doc.line("The rules are off: none starts an agent until they are turned on (`rules` with `what` `on`).");
    }
    if listed.is_empty() {
        doc.line("There are no rules.");
    }
    // One rule is shown whole, a list with the start of each task.
    let most = if name.is_some() { 6_000 } else { 300 };
    let mut structured = Vec::new();
    for each in listed.iter().take(MOST_RULES) {
        let rule = &each["rule"];
        let text = |key: &str| word(rule[key].as_str().unwrap_or("?"), 100);
        let number = |value: &Value| value.as_u64().map_or_else(|| "?".to_string(), |n| n.to_string());
        let filter = ["service", "mount"]
            .iter()
            .find_map(|key| Some(format!(" for {}", word(rule[*key].as_str()?, 200))))
            .unwrap_or_else(|| ", no filter".to_string());
        let program = rule["agent"].as_str().map_or_else(
            || "a command".to_string(),
            |agent| word(agent, 40),
        );
        doc.line(format!(
            "{}: on {}{filter}, runs {program}, may {}. At most {} minutes a run, {} between starts, {} starts in 24 hours. {} starts in the last 24 hours; {}; added {}.",
            text("name"),
            text("event"),
            text("may"),
            number(&rule["longest_minutes"]),
            number(&rule["pause_minutes"]),
            number(&rule["per_day"]),
            number(&each["starts"]),
            word(each["state"].as_str().unwrap_or("?"), 20),
            each["added"].as_u64().map_or_else(|| "?".to_string(), utc),
        ));
        let mut task = String::new();
        let command: Vec<String> = rule["command"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(quoted)
            .collect();
        if !command.is_empty() {
            task = format!("Command: {}\n", command.join(" "));
        }
        task.push_str(rule["instructions"].as_str().unwrap_or_default());
        doc.quoted(&format!("the rule {}", text("name")), &task, most);

        // The instructions stand in the words only, between their marks.
        let mut facts = each.clone();
        if let Some(rule) = facts["rule"].as_object_mut() {
            rule.remove("instructions");
            if let Some(command) = rule.get_mut("command").and_then(Value::as_array_mut) {
                command.truncate(16);
                for part in command {
                    if let Some(text) = part.as_str() {
                        *part = json!(clean::clean(text, 200));
                    }
                }
            }
        }
        structured.push(facts);
    }
    if listed.len() > MOST_RULES {
        doc.line(format!(
            "{} more are not listed. `rules` with `what` `show` and a `name` shows one.",
            listed.len() - MOST_RULES
        ));
    }
    let mut facts = json!({ "what": "show", "rules": structured });
    if let Some(on) = on {
        facts["on"] = json!(on);
    }
    if let Some(stopped) = stopped {
        facts["stopped"] = json!(stopped);
    }
    reply(doc, facts)
}
