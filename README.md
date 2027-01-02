# recmcp

Lets the AI agent you already use install software and look after a system for
you, and asks you before something changes.

recmcp is a server for the [Model Context Protocol](https://modelcontextprotocol.io)
(MCP). Claude Code, Codex, OpenCode and other agent programs start it and get
tools to find, install, update and remove software, run commands and follow long
jobs. It also shows you pages for the same things in chat programs that can
display them. It calls no AI model and opens no network port.

It comes in two forms:

- in the container [AcornOCI](https://levitateos.org), a small AI-native base
  image (an alternative to Alpine) that repairs itself with the person's agent;
- on LevitateOS, EmberOS and AcornOS, where the agent can also read the state of
  the computer and, when you allow it, change the system.

## Try it

You need Podman and an agent program. Download `acornoci.oci.tar` from the newest
AcornOS release on the
[releases page](https://github.com/LevitateOS/releases/releases). Then, in the
folder that holds the file, start the container and connect Claude Code to it:

```sh
podman run -d --init --name acornoci -v acornoci-home:/var/home/acorn oci-archive:acornoci.oci.tar sleep infinity
claude mcp add acornoci -- podman exec -i acornoci recmcp
```

Then ask your agent to install something in acornoci. For a chat program that
cannot show recmcp's questions, put `--host-asks` at the end of the second line.
On LevitateOS, EmberOS and AcornOS there is nothing to set up: an installed
agent program is connected by itself.

## Get and build it

recmcp is built inside the LevitateOS repository, with the crates it shares. You
need Rust 1.93 or newer.

```sh
git clone --recurse-submodules https://github.com/LevitateOS/LevitateOS.git
cd LevitateOS
cargo build --release -p recmcp                      # for the container
cargo build --release -p recmcp --features system    # for a whole system
```

Both commands write `target/release/recmcp`. Software is installed by
[Recipe](https://github.com/LevitateOS/recipe), which must be there too. recmcp
is also a library: [recweb](https://github.com/LevitateOS/recweb) is built on it.
What belongs in recmcp and what does not is in [docs/scope.md](docs/scope.md).

## What an agent can do

19 tools, in `src/tools.rs`. Each answers in words first and then as JSON, at
most 12 KB. The words are also a field of the JSON, `message`. Some chat
programs give the agent only the JSON and drop the words, and then the marks
around a stranger's text and the advice for the next step would never arrive. So
a long body that is already in the words (a file, a recipe, a command's output,
a Containerfile) stands in the words only, and so do what a recipe's author says
of it, why a program of a run failed, the command lines of processes and the
targets of links; the folder names of `read_file` and the lists of
`find_recipes` stand in both.

| Tools | What they do |
| --- | --- |
| `find_recipes`, `read_recipe`, `installed`, `history` | the recipes in the added sources, what a recipe may use, what is installed and what has an update, and what was done to it |
| `install`, `update`, `remove`, `change_sources`, `clean_up` | changes, carried out by `recipe` |
| `run_command`, `read_file`, `write_file`, `container` | work in the container as its ordinary account |
| `run_status`, `stop_run` | follow a run, or stop it |
| `containerfile` | the text of a Containerfile with the same programs; it builds nothing |
| `show` | opens a page for the person |
| `page_read`, `page_change` | for the pages only |

Both generations of the protocol work: 2026-07-28, where every request stands
alone, and 2025-11-25 and 2025-06-18, which begin with `initialize`.

## The question

`src/ask.rs` decides which changes need a yes, and it is the only place that can
allow one. Nothing needs a yes to read, to stop a run, to fetch the list of a source of
the account's own again, or to delete downloads, build material and logs
(also the system's, with `for` `everyone`). Everything else does, and so does
`clean_up` with a `name`, because the cleanup of that recipe runs then, and so
does `change_sources` for everyone, `refresh` included. `tell_person`, on a full
system, changes nothing here and asks nobody. Nor does `rules` there: adding,
trying and turning on recagent's rules need root through `sudo` without a
password, which is what a mark gives, and recmcp asks no question of its own.

- A question is made of checked facts (`recipe info --json`): every program with
  its version and its source, every other recipe that runs because it is needed,
  the limit of the download, the hosts, whether programs start while it
  installs, what is new compared with the installed version, and the command.
  Characters nobody can see are spelled out. A question over about 2 KB is refused.
- Only the choice that says yes is a yes. A no, silence for ten minutes and an
  answer that cannot be read are a no.
- A yes is for one call, once. For software of the account's own, `recipe` gets
  `--approve NAME=DIGEST` for every recipe that would run, so a recipe that
  changed after the question starts nothing. Recipe has no such check for
  software for everyone: there the recipe that runs is the one that is there
  when the run starts.
- For `run_command` and `write_file` the person can allow every call for one
  hour. The agent then gets a pass, which is good for these two and ends with
  the process.
- A no that came less than a second after the question was sent is not a
  person's: nobody reads a question that fast, so the chat program most likely
  never showed it. The answer says so (`declined` and `not_shown`), tells the
  agent not to call again in this chat, and tells the person's way out:
  `--host-asks`. It is never taken for a yes, and it changes nothing about the
  calls after it. A yes is a yes however fast.
- Where the host cannot show a question, its own approval is the only check for
  the agent's tools, and the answer says so. With `--strict` they are refused
  there. A page changes nothing there: it gives the agent a sentence instead.

What a stranger wrote (descriptions, file contents, output) stands between
marked lines that say where it is from. A command that the person allowed can do
all that the account can, and reach the network: the question says that too.

## Running it

```
recmcp [--strict | --host-asks] [--pass-env NAME]...
```

`--host-asks` leaves the question to the chat program: for one that cannot show
recmcp's, and asks before a tool itself. recmcp then sends no question, even
where the host says it can show one. The agent's tools go on as where the host
cannot ask (the answer says the host's own approval was the only check), and a
page's change is refused with a sentence for the agent. No passes are offered.
The tools that can need a yes (`install`, `update`, `remove`, `change_sources`,
`clean_up`, `run_command`, `write_file`) say `anthropic/requiresUserInteraction`
in `tools/list`, which Claude Code answers by asking the person first, in every
permission mode. Only the command line turns it on, and it cannot be had with
`--strict`.

Started as root in the container, it becomes the account `acorn` before it reads
a request. Of its environment it passes on the proxies and what `--pass-env` names.

In a container made with `--cap-drop=ALL` it cannot become that account: start it
there with `exec -i -u acorn`. A folder of yours at `/work` can be written with
Podman without root when the container was made with
`--userns=keep-id:uid=1000,gid=1000`; without that it can only be read, and the
tools say so.

Outside a container, `--dev` stays the account it was started as, and takes
another `recipe` from `RECMCP_RECIPE` and another store from
`RECMCP_RECIPE_STORE`:

```
HOME=/tmp/try RECMCP_RECIPE=target/release/recipe target/release/recmcp --dev
```

A static program for the container, on a computer without a musl compiler:

```
CC_x86_64_unknown_linux_musl=gcc cargo build --release -p recmcp --target x86_64-unknown-linux-musl
```

## On a full system

Built with the feature `system`, recmcp serves a whole computer (LevitateOS,
EmberOS, AcornOS) instead of the container. An agent gets it with
`claude mcp add --scope user levitate -- recmcp`. The tools read the system
(`system`, `logs`, with the boot loader and Secure Boot in `system` with `part` `boot`) and change software for the account alone, asking the person
each time. To let the agent change the system, the person gives it a level, for 8
hours unless they say otherwise.

The commands here are those of the systemd systems. AcornOS runs OpenRC and has
`doas`, and recmcp says `doas`, `rc-service` and `rc-update` there; what else
differs is in [docs/acornos.md](docs/acornos.md).

| | Two roots | One root |
| --- | --- | --- |
| `sudo recmcp allow prepare` | reads what each root has of its own (`root_changes`) and fills the spare root: `prepare_root`, `recover` (finishes or undoes a system change that a power cut or a crash cut off), `logs_change` (manages journald retention, per-service rate limits and archived file cleanup, asking nobody), and `install`, `update` and `remove` with `for` `everyone`. Nothing in the spare root is active until the computer starts into it | there is no spare root, so this level is not given |
| `sudo recmcp allow change` | also `start_root`, `undo_settings`, `service`, `firewall_change`, `put_recipe`, `change_sources` with `for` `everyone` and `restart` | `install`, `update`, `remove`, `recover`, `logs_change` (asks nobody) and `prepare_root` with `what` `update` (`recupdate apply`), in the running system, and `service`, `firewall_change`, `put_recipe`, `change_sources` with `for` `everyone` and `restart` |

With two roots, the settings in `/etc` are saved before the first lasting change
of services or the firewall (again after an hour without one, or a restart).
`sudo recab status` lists the save points, and `sudo recab settings restore NAME`
brings one back.

`firewall_state`, `firewall_check` and `firewall_change` run `recfirewall state`,
`check` and `change` and pass on what it answers, the errors too. Reading needs no
level; with `change`, root's helper also looks at what the account cannot: the
rules in force, who was refused and the rules of other programs. A preview
(`preview`) needs no level and asks nobody.

Where the program `recfirewall` is not installed (a release with firewalld), the
one tool `firewall` takes the place of the three and opens or closes a port or a
service through firewalld, and `system` shows firewalld's zone. Which it is, is
looked at once at the start, and by root's helper for itself. This goes when no
supported release has firewalld (`src/tools/firewalld.rs`, `src/ops/firewalld.rs`).

`tell_person` sends the person a short message on their phone, for when they are
not at the chat. It asks nobody, and it is off until the person sets it up:

| | |
| --- | --- |
| `sudo recmcp messages ntfy` | makes a topic, shows it (as a QR code too) for the [ntfy](https://ntfy.sh) app, and sends a test message; run again, it shows the same one. `--server https://HOST` for a server of your own, `--new` for a new topic |
| `recmcp messages` | whether it is set up, without the topic |
| `sudo recmcp messages off` | turns it off |

The topic is like a password: whoever knows it can read the messages and send
others. It is in `/var/lib/recmcp/messages/UID.json`, which root writes and the
account reads. So a program of the account cannot turn the messages off or send
them elsewhere, but it can read the topic; the tools never say it. The server
the messages go through can read them. With a server of your own, an iPhone gets
them late unless that server is set up for it (`upstream-base-url` in ntfy's
own settings).

`rules` sets up agents that start by themselves when something happens, with no
chat open. It is offered only where recagent is installed when the server starts;
without it the tool, its line in `instructions` and the
part about rules in the skill `react-to-events` are left out. recagent keeps the rules, watches and starts the agents; recmcp keeps
nothing and passes its answers on. `what` is `add`, `show`, `try`, `remove`,
`off` or `on`. It goes through no level and not through root's helper: `add`,
`try` and `on` run `sudo -n recagent`, and where sudo refuses, the answer is the
command for a terminal (for an account that is no administrator, one with
`--user NAME` for an administrator to run); the others run without root. The instructions go to
recagent on standard input. Only a recagent that root alone can change is run.
With `--dev`, `RECAGENT_BIN` and `RECMCP_SUDO` name stand-ins.

`sudo recmcp allow` lists what is given, and `sudo recmcp allow none` takes it
back. Each change of the running system asks the person in the chat. Where nobody
can be asked it is refused, and the answer names the command for a terminal.
The spare root is open: `prepare_root` copies into it with `prepare`, also with a side for each clash (`take_a`, `take_b`) or as a clean copy (`fresh`). No grant covers letting an encrypted system's initramfs in without its unlock step (`allow_no_unlock`): the answer says what would happen, and the person runs the command with sudo in a terminal.

The question is not the limit: every program of that account can use the grant
without it. The limit is a helper that runs as root with a fixed list of
operations (`src/helper.rs`), and some things it leaves to the person at every
level (`src/limits.rs`). The design, and what a grant does not reach, is in
[docs/full-systems.md](docs/full-systems.md).

## How an agent program gets it

On a full system nobody types a command for this. The person installs an agent
program (Claude Code, Codex, OpenCode, pi, Muse, or one of the table below), with Recipe or in the way
its maker says, and starts it: the server is there, named after the system
(`levitate`, `ember`, `acorn`). Nothing is run as root, no model is called, and
the person's own servers are not touched.

- **Codex** reads `/etc/codex/config.toml` for every account. The image carries
  the server there; Codex merges it under the person's own file.
- **Claude Code, OpenCode, pi and Muse** have no file for the whole system that
  leaves the person's own servers alone (Claude Code's `managed-mcp.json` shuts
  them out; OpenCode 2's cannot be switched off by the person; pi has none; Muse's
  refuses MCP servers). So `recmcp connect` adds the server to the settings of
  the account that runs it, through the program's own command where it has one
  (`claude mcp add`), else by one careful change of its file (pi, Muse, whose
  own command would start the whole program, and OpenCode): whole or not at all, nothing else in it touched, comments,
  order and permissions kept, a link followed only to a file of the account, a
  file it cannot read left as it is with a line that says why.
- **The others** keep their servers in one table of a JSON file, and get an entry
  there in the same careful way:

  | Program | File |
  | --- | --- |
  | Antigravity | `~/.gemini/config/mcp_config.json` |
  | Gemini CLI | `~/.gemini/settings.json` |
  | Cursor, Grok Build | `~/.cursor/mcp.json` |
  | Copilot CLI, VS Code | `~/.copilot/mcp-config.json` |
  | Zed | `~/.config/zed/settings.json` |
  | Windsurf, Devin | `~/.config/devin/mcp_config.json` |
  | Claude Desktop | `~/.config/Claude/claude_desktop_config.json` |
  | Cline | `~/.cline/data/settings/cline_mcp_settings.json` |
  | Kiro | `~/.kiro/settings/mcp.json` |
  | Amp | `~/.config/amp/settings.json` |
  | Droid | `~/.factory/mcp.json` |
  | Qwen Code | `~/.qwen/settings.json` |
  | Crush | `~/.config/crush/crush.json` |
  | Kilo | `~/.config/kilo/kilo.json` |

  The file names are from the makers' documentation of December 2026. Goose is not connected: its settings are YAML,
  which this cannot change without losing the person's comments.
- On AcornOS a script in `/etc/profile.d` runs `recmcp connect --quiet` at each
  login, and Recipe starts it too after it installs or updates a program for an
  account. On the systemd systems a user unit runs it at every login and
  whenever something changes in a folder where agent programs appear
  (Recipe's `profile` folders first: `~/.local/share/recipe`, `/var/lib/recipe`,
  `/usr/lib/recipe`; then `/usr/bin`, `/usr/local/bin`, `~/.local/bin`, `~/.opencode/bin`, ...), so a
  program installed a minute ago has it in the same session, also one that
  Recipe did not install. It costs nothing while idle, shows nothing, and when
  it fails (a program still being written, a broken file) the next change tries
  again. Where the person already has an entry of that name, also a changed one,
  it does nothing.

To see it: `recmcp connect --list` (per program: not installed, connected,
switched off by you, or what is wrong), or the program's own command
(`claude mcp list`, `codex mcp list`, `opencode mcp list`, `pi mcp list`,
`muse mcp list`).

To switch it off for good: `recmcp connect --remove` (or only one program:
`recmcp connect --remove claude`). It takes the entry out, and that account
remembers, in `~/.local/state/recmcp/connect.json`, that it must not come back.
Taking it out with the program's own command (`claude mcp remove levitate`)
works the same: recmcp sees that its entry is gone from a settings file that is
still there and leaves it gone. When the whole settings file is gone (a fresh
start), nothing was taken out on purpose, and it connects again. For Codex
the entry is the system's, so `--remove` writes `enabled = false` for it in
`~/.codex/config.toml`, which you can also do by hand. `recmcp connect --again`
puts it back.

To add it by hand, as the account that is to have it (`levitate` is the name of
this system's server; use `ember` or `acorn` there):

```sh
claude mcp add --scope user levitate -- recmcp
codex mcp add levitate -- recmcp
opencode mcp add levitate --global -- recmcp      # OpenCode 2
pi mcp add levitate -- recmcp                     # then add "exposure": "direct" to its entry in ~/.pi/agent/mcp.json
muse mcp add levitate --user -- recmcp
```

From another computer, over SSH, the agent program runs there and starts recmcp
on the system through the connection. Put the command in the program's settings
as the one to start, with `ssh` in front: `claude mcp add --scope user levitate
-- ssh -T you@that-computer recmcp`. recmcp speaks on standard input and output
and asks the person in the chat program, so nothing else is needed on that
side; on the system itself `recmcp connect` is not needed for it.

## Runs

Each change and each command is a run. `recmcp run` reads one task on standard
input, makes its folder, says its number and detaches, so a run goes on when the
host or the server has ended. Its folder is under `~/.local/state/recmcp/runs/`,
root's under `/var/lib/recmcp-runs/`; `src/run.rs` says what is in it. There is
one list of runs, whichever program started them.

A host that declares `io.modelcontextprotocol/tasks` (Claude Code does) gets a
task in place of the number when a call's run goes on for longer than three
seconds. The task is another view of the run: its name is the run's number, so
it is found again after recmcp was started anew, and its end holds what
`run_status` says. A call starts one run at most, also `install` with ten names,
so it has one task. **A task goes on when the server ends:** a host may close
recmcp at any time without losing work.

A call that waits for a run tells the host in between how far it is
(`notifications/progress`), when the host sent a progress token: each step of
Recipe and recab, and the percent of a download, at most once a second.

## Skills and prompts

The skills are short instructions for the work an agent does here, in the Agent
Skills format: `skills/system/` for a full system (software with Recipe, changing the
system with recab, updating the whole system, finding out what is wrong, reporting
a crash of our own programs, writing a recipe, reacting to events) and
`skills/container/` for the container (software and writing a recipe). They are
packed into the program (`src/skills.rs`), and a host
that speaks the extension `io.modelcontextprotocol/skills` of 2026-07-28 gets them
with `skills/list` and `skills/get`, and the files by `resources/read` (and
`resources/directory/read`), with sizes and SHA-256 digests. The older versions have
no such extension, so they only get the files as resources.

The same files are prompts (`prompts/list`, `prompts/get`), one for each skill. The
list is the same for every host, as the standard asks, so a host that shows both shows
each skill twice: OpenCode as the skill `levitate:write-a-recipe` that the agent loads
and as the command `/levitate:write-a-recipe` that the person types; Claude Code as
a slash command `/mcp__levitate__write-a-recipe` beside its skill. They are two
roles for one text (the agent picks a skill, the person picks a command), and a
host that wants only one can leave the other out.
Nothing an agent needs at the start stands only in a skill: that is in `instructions`.

The server's `serverInfo` has the mark of the system as an icon (a data URI from
`icons/`, about a kilobyte), in the answer to `initialize` and `server/discover` only.

`scripts/check.sh` is the quick check: clippy for both builds, and
`scripts/check-skills.py`, which asks the built program for its skills and checks that
every tool, argument and command line a skill names exists (`recipe` and `recab`
against their `--help`, skipped where they are not installed).

## The official tests

`scripts/conformance.sh [RECMCP [SPEC-VERSION...]]` runs the MCP conformance tests
(github.com/modelcontextprotocol/conformance, version 0.2.0) for 2026-07-28 and
2025-11-25, and the scenarios of the skills and tasks extensions. They speak HTTP, so
`tests/conformance/bridge.py` stands between: it listens on 127.0.0.1 for as long as
the run takes, starts recmcp with a throwaway HOME and a clean environment, and is no
part of the product. What may fail is in `tests/conformance/expected-failures.yml`
with the reason. Most of it is tests that call tools, prompts and resources of the
suite's own example server. The tests for events and the pages (`ui`) do not exist in
that version.

## Events

Only with the feature `system`, and only for 2026-07-28: the extension
`io.modelcontextprotocol/events`, which is a beta. A host opens a stream with
`events/stream`, and the agent need not look again and again.

| Event | When |
| --- | --- |
| `release_available` | the daily check found a newer release |
| `service_failed` | a service failed and is not started again; `service` names one |
| `root_fell_back` | a root did not start well, and recab goes back to the other one |
| `disk_nearly_full` | a disk of this computer passed 90% |
| `log_flood` | systemd only: one verified sender wrote over 1,000 log lines in a minute, three minutes in a row |
| `log_new_error` | systemd only: a message kind with importance 0 to 3 that was not in the log before appeared (once per start) |

An event holds names, numbers and times, and never a text from the log: whoever
wants the reason asks `logs`. What held already when the stream was opened is
not told, and a service that keeps failing is told once. The first three have a
cursor, so a host that was away hears what it missed, as far back as the system
keeps its log. On the systemd systems `service_failed` needs an account that may
read that log (the group `systemd-journal` or `wheel`). `root_fell_back` comes
from recab's file `/var/lib/recab/fell-back.json`, on systemd also from the
journal for an older recab, and is there only on a system with two roots.
`system`, `start_root`, `restart` and `prepare_root` read the log for what became
of the spare root. Where the log does not reach back that far, they say that it
does not say.

On AcornOS `service_failed` comes from OpenRC's state: at once for a service that
did not start, when the computer (or a runlevel) started or later by hand, and
within about a minute for one whose program is gone. OpenRC does not mark a start
by hand that failed, so recmcp sees the service leave `starting` without being up;
a start cancelled with Ctrl-C counts too. `failed_at` is when it was seen, and
there is no cursor: after a broken connection the failures that OpenRC still
holds are told. A fallback counts as news for a day there, because no list of
starts is kept, so a second restart on that day can tell it again
([docs/acornos.md](docs/acornos.md)). There is no `events/poll` and no webhook. With `--dev`,
`RECMCP_JOURNALCTL`, `RECMCP_SYSTEMCTL`, `RECMCP_RECUPDATE_STATE`
and `RECMCP_RELEASE_FILE` name stand-ins.

## For recagent

recagent starts agents when something happens, with nobody signed in and no
server running. It does not notice events or send messages itself: it runs
recmcp as a child, so that this code exists once. Both commands are there only
with the feature `system`, and neither speaks MCP or needs a session.

`recmcp events` is run by root, or by an account that may read the system's log
(the group `systemd-journal` or `wheel`). It prints one line of JSON for each
event, at once:

```
{"at":1798000000,"data":{"failed_at":"...","result":"exit-code","service":"nginx.service"},"event":"service_failed"}
```

`event` is a name of the table above, `at` is in Unix seconds, and `data` is what
the MCP stream sends for it. First comes every event that holds already, with
`"held":true`: a newer release, the services that are failed, the disks that are
nearly full, and a root fallback of this start of the computer or the one before
it. Then only what is new, as in a stream. It ends with status 0 when its
standard input closes, and with status 1 and the way on when it may not read the
log.

`recmcp tell --user NAME` is run by root (`sudo`, on AcornOS `doas`). It reads a message on standard
input, cuts it at 1000 characters, and sends it through what `sudo recmcp
messages ntfy` set up for that account (a name or a number). It takes 15 seconds
at most.

| Status | |
| --- | --- |
| 0 | sent |
| 3 | no messages are set up for that account |
| 1 | it failed: not root, no such account, an empty message, a bad file, curl |

## Pages

`web/` holds plain ES modules, without a framework. `src/web.rs` joins them into
one document, `ui://recmcp/app`, which a host shows in a sandbox: it reaches
nothing but the host, and the host calls the tools for it. `recmcp view` prints
it.

`web::SHARED` is the same in every program that has these pages. Those files
reach what is different through three modules each program brings itself, with
the same exports: `api.js`, `kit/frame.js` and `kit/shell.js`. A program with
runs it draws itself says so with `drawOwn` of `kit/run.js`.

## What programs and modules share

| Type | What it is |
| --- | --- |
| `Surface` | what a program hands over: name, version, its sets of operations, its own page files, and the store the recipe list is read from (none: the account's own) |
| `ops::Op` | one operation: name, arguments with their checks, whose rights it needs, the form of its answer, whether it changes something, and `build`, which makes its command |
| `ops::Kind::Other` | an argument only one set knows: the set brings the check |
| `ops::Own` | an answer a program makes itself, where no one command gives it |
| `ops::Context` | what is known beside the ask: the program, `--dev`, who asks, the store, and the `approvals` of the recipes the person was asked about |
| `wire::Failure` | why something did not happen: `kind`, the command's own words, the command and its exit code |
| `wire::RunTask`, `RunRecord`, `OutputLine`, `RunEnd` | a run: its task and its files. `confirmed_by` is `person` or `host` |
| `run::Look` | one look at a run: the run, its new lines, the number to ask for next |
| `wire::By` | who asked for a run: `agent`, `page` or `browser` |
| `tools::Tool`, `Caller`, `Side`, `Reply` | a tool, who calls it, and its answer in words and as JSON |
| `ask::Question`, `Binding`, `Allowed`, `Stop` | what is asked, what the yes is for, the permission, and why a tool ends without its answer |
| `mcp::Options`, `Host` | the command line, and the host of one request |

A read is `ops::read(op, args, &context)`; it refuses an operation that changes
something. A change is

```rust
let allowed = ask::need(question, binding, caller)?;
match allowed.carry_out()? {
    ask::Done::Run(started) => …,
    ask::Done::Answer(answer) => …,
}
```

Only `ask.rs` can make an `Allowed`, and `run::start` takes nothing else.

The file `UPDATE-NEEDS` names the versions of other LevitateOS tools that this
version needs; the release tools read it.

## Package

[recmcp.rhai](recmcp.rhai) is its Recipe package. There is one archive for systemd and one for OpenRC, each the installed tree: the tree LevitateOS's `install-tools` recipe makes of this program (built with `--features system`) and [system/](system/), and `usr/share/licenses/recmcp/` with `LICENSE-MIT`, `LICENSE-APACHE` and the build's `THIRD-PARTY-LICENSES.txt`. In place of `etc/codex/config.toml` it holds `codex/NAME/config.toml` for each system (`levitate`, `ember`, `bloodloss`; `acorn` in the OpenRC one), made from [config.toml.in](system/etc/codex/config.toml.in).

## Licence

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at
your option.
