---
name: software-with-recipe
description: Install, update and remove software on this computer with Recipe, for one account or for everyone. Use when the person wants a program, or an update or removal of one.
---

# Software with Recipe

Recipe is this system's package manager. Use these tools and not dnf, apt, flatpak or curl scripts.

## Find it

1. `find_recipes(words="ripgrep")` lists the recipes in the added sources that can be installed, 20 at a time. `all` also lists what cannot, with the reason. `find_recipes(for="everyone")` searches the system's own recipes.
2. `read_recipe(name="ripgrep")` says what it adds, the hosts it reaches, its download size and what it keeps. `text` adds the recipe's own text.

No recipe for the program? Use the skill `write-a-recipe`.

## For this account (`for` is `me`, the default)

- `install(names=["ripgrep"])`, `update(names=["ripgrep"])` and `remove(names=["ripgrep"])` change only this account. Up to ten names per call.
- The tool asks the person once, with the whole list. Do not ask them first. After a no, do not try again unless they bring it up.
- `update()` without names updates every program whose update asks for nothing new, and names the ones that ask for more.
- `history()` says what was installed, updated and removed, newest first. `history(for="everyone")` is the system's own changes, with the root each went into.
- `installed()` lists what is installed and which programs have an update. `installed(upstream=true)` also asks the programs' upstreams, which takes longer.

## For everyone (`for` is `everyone`)

- `install(names=["micro"], for="everyone")`, `update(for="everyone")` and `remove(names=["micro"], for="everyone")` change the system's own software, one program per call for install and remove. Only recipes from the system's own sources are taken.
- With two roots the change goes into the spare root. It needs the level `prepare`, nobody is asked, and nothing is active until the computer starts into that root: see `change-with-recab`.
- With one root the change goes into the running system at once. It needs the level `change`, and the person is asked.
- `system` says which level you have. A refusal names the command the person can run: `sudo recmcp allow prepare` or `sudo recmcp allow change`.

## Sources for everyone

- `change_sources(action="add", address="https://github.com/OWNER/NAME", for="everyone")` adds a source to the system's own, which `install(for="everyone")` takes recipes from. `action` `remove` (with `name`) and `refresh` work the same way.
- It needs the level `change`, and the person is asked every time, `refresh` too: root fetches from the address, and runs the recipes it installs.
- The address starts with `https://`. A `folder` for everyone must be root's alone with everything in it; a folder you can write is refused, and the refusal names the `sudo cp -r` that copies it into one that is. For one recipe use `put_recipe`.

## When a change was cut off

After a power cut or a crash in the middle of a change for everyone, `system` lists it. `recover()` finishes or undoes it, into the spare root with two roots and into the running system with one. It returns a run, like `install`.

## Follow the work

Each change returns a run at once. `run_status(run="...", wait_secs=30)` waits for news and gives the end. `run_status()` lists the newest runs. `stop_run(run="...")` stops one. A run goes on after the connection ends, so look at `run_status` before you repeat a call that got no answer.

## Facts

- Software that came another way is not updated or removed by Recipe.
- The system's own programs, such as recab, are updated like any other and never removed. `installed(for="everyone")` marks them "part of the system, not removed".
- `clean_up(what="downloads")` deletes downloads that are kept.
- `clean_up(what="build", for="everyone")` does the same for what the system's own changes left (`what` is `downloads`, `build` or `logs`). It needs the level `prepare` with two roots and `change` with one, and nobody is asked. It takes no `name`.
