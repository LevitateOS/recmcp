# recmcp on full systems

Design, 2026-12-15, accepted by the owner the same day. Nothing here is built.

recmcp is the MCP server of AcornOCI, the container system. This design brings it
to LevitateOS, EmberOS and AcornOS, which are made to be run by the person's own
AI. There an agent needs more than software: the two roots, releases, services,
logs, disks and the firewall.

## 1. What exists

- **recmcp**: 16 tools for AcornOCI, the question to the person, and the pages.
- **recweb**, the web console, is built on recmcp in unreleased code. Its 20
  operations for recab, releases, services, logs, disks and the network are ready
  to use, and `recweb mcp` already speaks MCP over SSH.
- **The gap is a rule, not code.** `recmcp` REQ-32 refuses an agent every change to
  the system and sends the person to the web console. An agent can look after its
  person's own programs, and nothing else. That does not fit systems that an AI
  administers.

## 2. The decision in short

1. One program, `recmcp`, in the base of all three systems. No web server is
   needed for it, so a desktop does not get one.
2. A person allows an agent to change the system, once, with their password, at one
   of two levels and for a stated time.
3. The limit is enforced by a helper that runs as root. The chat is never the
   limit.
4. Everything that can go into the spare root goes there, so that the running
   system stays as it was.

## 3. Who may do what

| Level | The agent can | Worst case |
| --- | --- | --- |
| **look** (always there) | Read roots, releases, software, services, logs, disks and network, as far as the person may. Change the person's own software, after a question. | As today |
| **prepare** | Also: copy the running root to the spare one, install a release there, and install, update or remove system software there | The spare root is spoiled and has to be copied again. Accounts and first-time files of software installed there stay in `/etc` and `/var` |
| **change** | Also: start, stop and enable services, open and close ports, undo settings, choose the root that starts next, restart | The running system stops doing its work |

- `sudo recmcp allow prepare` gives it for 8 hours. `--for 30d` and
  `--until-removed` are longer, and `sudo recmcp allow none` takes it back.
- The grant names one account. It is a root-owned file in `/var/lib/recmcp/`: both
  roots share it, and no restored `/etc` brings it back. A sudo rule lets that
  account start the root helper and nothing else.
- The helper works in a unit of systemd, out of the account's reach, and reads the
  grant there right before each operation. It knows the fixed list of operations,
  checks every argument itself, and takes no command lines.
- Each grant, run, stop and refusal without a grant is a line in the system log.
- `prepare` installs only from the system's own recipe sources, because
  `recipe --system` reads no others. A recipe the agent wrote can be installed
  for the person, not for the system. Adding a system source stays with the
  person.
- Both roots share `/etc` and `/var`. Software installed in the spare root may bring
  an account of its own, such as `postgres`, and first-time files. Those are there
  at once and stay when the root is copied again. They come from the system's own
  recipes, never from the agent.
- Recipe runs a system recipe again from the paths and with the options it has on
  record. So the helper refuses while somebody other than root can write to one of
  them, for instance after a person installed for everyone from a folder in their
  home, and for options it cannot judge, such as `--define`.
- **One-root installations have no `prepare`.** A change there touches the running
  system, so it needs `change`.

### What this does not protect

An agent in a terminal has a shell as the same account. It can call the helper
without recmcp and without any question in the chat. So **a grant means: the
agent may do all of this unasked**. The question in the chat is a courtesy and a
record, and this document never counts it as a limit.

Stopping a run needs the grant as well. A run that outlives its grant goes on to its
end, and only root stops it.

If the account can use `sudo` without a password, no level means anything. The
`system` tool then says so in its first line.

## 4. The tools

Nineteen. Eleven are AcornOCI's: `show`, `find_recipes`, `read_recipe`,
`installed`, `install`, `update`, `remove`, `change_sources`, `clean_up`,
`run_status` and `stop_run`. `install`, `update` and `remove` get `for`: `me` or
`everyone`.

| New tool | What it does | Level |
| --- | --- | --- |
| `system` | Facts: what this computer is, what needs attention, roots, release, services, disks, network, and the level this agent has | look |
| `logs` | Reads logs by service, time, importance and text | look |
| `prepare_root` | Fills the spare root: a copy of the running one, or the newest release | prepare |
| `start_root` | Starts the spare root at the next boot, once; takes that back; or keeps the running root as the default | change |
| `undo_settings` | Sets one setting in `/etc` back to what the system ships, or brings back those saved before an update; applies at the next boot | change |
| `service` | Starts, stops, restarts, enables or disables a service | change |
| `firewall` | Opens or closes a port or a service | change |
| `restart` | Restarts the computer | change |

Not here: `container`, `containerfile`, `read_file`, `write_file` and
`run_command`. An agent on the computer, or one with SSH to it, has a shell and
files already.

Not here either: a tool that runs any command as root or writes any file in
`/etc`. That would make the levels pointless. Editing settings comes when recab
keeps a history of `/etc` with an undo for each change.

## 5. How an agent works with it

The server's `instructions`, which a host gives to the agent at the start, say the
following in under 2 KB:

1. Read `system` first. It names what needs attention.
2. Change the spare root, not the running one. Nothing there is active until the
   computer starts into it.
3. Copy first when the spare root is older than the running one. `prepare_root`
   refuses to discard changes somebody made there by hand, unless told to.
4. `/etc` and `/home` are shared. Going back to the other root does not undo a
   setting or bring back a file.
5. After a restart, read `system` again and compare.

Every refusal names the way on. Without a grant, it gives the person the exact
command, and the page of the web console or the app that does the same.

**An update, start to end:** `system` shows a newer release. `prepare_root`
installs it into the spare root and follows the run. recab then starts that root
once, at the next boot. The agent reports, and the person restarts when it suits
them. If the new root does not start well, recab goes back by itself. A kernel
that hangs very early still needs the power button.

## 6. When it asks

- **look**: as on AcornOCI. Each install, update or removal of the person's own
  software is a question.
- **prepare**: no question for each change, because the grant was the yes and the
  result can be thrown away. One exception: discarding hand-made changes in the
  spare root asks, and is refused where nobody can be asked.
- **change**: always a question, with the facts. Stopping SSH, closing its port or
  the connection in use says so in the question (recweb REQ-14).
- **Nobody there**, as in a scheduled job: `prepare` works. What needs a question is
  refused and goes into the report, so an unattended agent never restarts the
  computer or touches a service.

Each run records the account, the level and whether a person was asked; the last is
what the caller says. recweb and the desktop apps show the same runs.

## 7. Changes by repository

| Where | What |
| --- | --- |
| recmcp | The operations of `recweb/src/ops/` move here, behind a build feature `system` that AcornOCI's build leaves out. The root helper, `allow`, the eight tools, the instructions. REQ-31 to REQ-33 are rewritten. |
| recweb | Uses them from there. `recweb mcp` goes; it was never released. Its own administrator access stays as it is. |
| builder, recipes | `recmcp` in the base of the three systems, with no grant |
| gui | Later: a page that shows and takes back the grant |
| test scenarios | On an A/B virtual machine: every operation at every level, an expired grant, another account, changed arguments, and a full update with a bad root that falls back |

**Adding it** is one line, as on AcornOCI. On the computer itself:
`claude mcp add --scope user levitate -- recmcp`. From another one:
`claude mcp add --scope user basalt -- ssh basalt recmcp`.

**Order**
1. LevitateOS and EmberOS. AcornOS follows: recweb's operations know systemd only,
   and the helper has to work with `doas` and OpenRC.
2. `look` and `prepare` first, then `change`.
3. After LevitateOS 1.2 is published, because every push to a pinned repository
   stops its build.

Not built: HTTP, several computers in one server, and anything that calls a model
or starts an agent (REQ-3).

## 8. Decided by the owner, 2026-12-15

Accepted as designed:

1. **An agent may change the system under a grant** the person gives once. This
   replaces REQ-32, which says never.
2. **`prepare` goes on without a question each time.** "Every install asks", of
   14 December, stays the rule for AcornOCI and for the person's own software.
3. **A grant lasts 8 hours** unless the person says otherwise.
