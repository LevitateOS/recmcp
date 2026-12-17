# recmcp

Software for a person, installed and run by an agent in a chat. recmcp is a
server that speaks [MCP](https://modelcontextprotocol.io) on standard input and
output, the pages it shows in the chat, and the library under both. `recmcp` is
the program in the AcornOCI container. Another program may build on the library
with operations and pages of its own; the library knows nothing about them.

Recipe does all the work on software, and recmcp decides nothing about it. What
recmcp adds is the question to the person before something changes, the runs that
outlive a connection, and the words for an agent.

## What an agent can do

18 tools, in `src/tools.rs`. Each answers in words first and then as JSON, at
most 12 KB. The words are also a field of the JSON, `message`. Some chat
programs give the agent only the JSON and drop the words, and then the marks
around a stranger's text and the advice for the next step would never arrive. So
a long body that is already in the words (a file, a recipe, a command's output,
a Containerfile) stands in the words only; the folder names of `read_file` and
the lists of `find_recipes` stand in both.

| Tools | What they do |
| --- | --- |
| `find_recipes`, `read_recipe`, `installed` | what there is, what a recipe may use, what is installed and what has an update |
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
allow one. Nothing needs a yes to read, to stop a run, to fetch a source's list
again, or to delete downloads, build material and logs. Everything else does,
and so does `clean_up` with a `name`, because the cleanup of that recipe runs
then.

- A question is made of checked facts (`recipe info --json`): every program with
  its version and its source, every other recipe that runs because it is needed,
  the limit of the download, the hosts, whether programs start while it
  installs, what is new compared with the installed version, and the command.
  Characters nobody can see are spelled out. A question over about 2 KB is refused.
- Only the choice that says yes is a yes. A no, silence for ten minutes and an
  answer that cannot be read are a no.
- A yes is for one call, once. `recipe` gets `--approve NAME=DIGEST` for every
  recipe that would run, so a recipe that changed after the question starts
  nothing.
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
EmberOS) instead of the container. It is in no release yet. An agent gets it with
`claude mcp add --scope user levitate -- recmcp`. The tools read the system
(`system`, `logs`) and change software for the account alone, asking the person
each time. To let the agent change the system, the person gives it a level, for 8
hours unless they say otherwise:

| | Two roots | One root |
| --- | --- | --- |
| `sudo recmcp allow prepare` | fills the spare root: `prepare_root`, and `install`, `update` and `remove` with `for` `everyone`. Nothing there is active until the computer starts into it | there is no spare root, so this level is not given |
| `sudo recmcp allow change` | also `start_root`, `undo_settings`, `service`, `firewall` and `restart` | `install`, `update` and `remove` with `for` `everyone`, in the running system, and `service`, `firewall` and `restart` |

`sudo recmcp allow` lists what is given, and `sudo recmcp allow none` takes it
back. Each change of the running system asks the person in the chat, and so does
throwing away what was changed by hand in the spare root. Where nobody can be
asked it is refused, and the answer names the command for a terminal.

The question is not the limit: every program of that account can use the grant
without it. The limit is a helper that runs as root with a fixed list of
operations (`src/helper.rs`), and some things it leaves to the person at every
level (`src/limits.rs`). The design, and what a grant does not reach, is in
[docs/full-systems.md](docs/full-systems.md).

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

## Events

Only with the feature `system`, and only for 2026-07-28: the extension
`io.modelcontextprotocol/events`, which is a beta. A host opens a stream with
`events/stream`, and the agent need not look again and again.

| Event | When |
| --- | --- |
| `release_available` | the daily check found a newer release |
| `service_failed` | a service failed and systemd does not start it again; `service` names one |
| `root_fell_back` | a root did not start well, and recab goes back to the other one |
| `disk_nearly_full` | a disk of this computer passed 90% |

An event holds names, numbers and times, and never a text from the log: whoever
wants the reason asks `logs`. What held already when the stream was opened is
not told, and a service that keeps failing is told once. The first three have a
cursor, so a host that was away hears what it missed, as far back as the system
keeps its log. `service_failed` and `root_fell_back` need an account that may
read that log (the group `systemd-journal` or `wheel`) and a system with
systemd. `root_fell_back` is there only on a system with two roots, and `system`,
`start_root`, `restart` and `prepare_root` read the same log for what became of
the spare root. Where the log does not reach back that far, they say that it
does not say. There is no `events/poll` and no webhook. With `--dev`,
`RECMCP_JOURNALCTL`, `RECMCP_SYSTEMCTL`, `RECMCP_RECUPDATE_STATE`
and `RECMCP_RELEASE_FILE` name stand-ins.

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
| `Surface` | what a program hands over: name, version, its sets of operations, its own page files, and the store the catalog is read from (none: the account's own) |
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

## Licence

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at
your option.
