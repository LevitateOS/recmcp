# recmcp

Software for a person, installed and run by an agent in a chat: a server that
speaks MCP on standard input and output, and the library under it. `recmcp` is
the program in a container. Another program may build on the library with
operations and pages of its own; the library knows nothing about them.

The tools (`tools.rs`, 18 of them) and the container's own operations
(`ops/container.rs`: about, processes, files, commands, Containerfile) are
built. Each tool answers in words first and then as JSON, at most 12 KB; what a
stranger wrote stands between marked lines. A question is built from checked
facts only (`recipe info --json`), in the same words for the same state, so a
second call after the host's answer asks and binds the same thing. `recipe
install` is called with one `--approve NAME=DIGEST` for every recipe that would
run, the ones that come along included.

## What programs and modules share

| Type | What it is |
| --- | --- |
| `Surface` | what a program hands over: name, version, its sets of operations, its own page files, and the store the catalog is read from (none: the account's own) |
| `ops::Op` | one operation: name, arguments with their checks, whose rights it needs, the form of its answer, whether it changes something, and `build`, which makes its command |
| `ops::Kind::Other` | an argument only one set knows: the set brings the check |
| `ops::Own` | an answer a program makes itself, where no one command gives it |
| `ops::Context` | what is known beside the ask: the program, `--dev`, who asks, the store, and the recipes the person was asked about with their `approval` (the digest `--approve NAME=DIGEST` takes) |
| `wire::Failure` | why something did not happen: `kind`, the command's own words, the command and its exit code |
| `wire::RunTask`, `RunRecord`, `OutputLine`, `RunEnd` | a run: its task and its files |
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

## Runs

`recmcp run` reads one task on standard input, makes its folder, says its number
and detaches. A run goes on when the program that started it has ended. Its
folder is under `~/.local/state/recmcp/runs/`, root's under
`/var/lib/recmcp-runs/`; `src/run.rs` says what is in it. There is one list of
runs, whichever program started them.

## Pages

`web/` holds plain ES modules, without a framework. `web::SHARED` is the same in
every program. Those files reach what is different through three modules each
program brings itself, with the same exports: `api.js`, `kit/frame.js` and
`kit/shell.js`. A program with runs it draws itself says so with `drawOwn` of
`kit/run.js`.

## Trying it

`--dev` takes another `recipe` from `RECMCP_RECIPE` and another store from
`RECMCP_RECIPE_STORE`, and stays the account it was started as.

## Licence

Dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at
your option.
