# recmcp on full systems

How recmcp works on LevitateOS, EmberOS and AcornOS: what an agent may read and
change, how a person allows it, and what holds the agent to that. What still needs
`sudo` in a terminal is in [gaps.md](gaps.md).

The commands here are those of the systemd systems. On AcornOS `doas` stands for
`sudo`, and `rc-service` and `rc-update` for `systemctl`; what else differs
there is in `docs/acornos.md`.

recmcp is also the MCP server of AcornOCI, the container system. LevitateOS,
EmberOS and AcornOS are made to be run by the person's own AI, and there an agent
needs more than software: the two roots, releases, services, logs, disks and the
firewall.

## 1. In short

1. One program, `recmcp`, in the base of all three systems. No web server is
   needed for it, so a desktop does not get one.
2. A person allows an agent to change the system, once, with their password, at one
   of two levels and for a stated time.
3. The limit is enforced by a helper that runs as root. The chat is never the
   limit.
4. Everything that can go into the spare root goes there, so that the running
   system stays as it was.

There is no page for the grant: it is given in a terminal. recmcp serves no HTTP
and one computer per server, and it calls no model.

## 2. Who may do what

| Level | The agent can | Worst case |
| --- | --- | --- |
| **look** (always there) | Read roots, releases, software, services, logs, disks and network, as far as the person may. Change the person's own software, after a question. | As today |
| **prepare** | Also: copy the running root to the spare one, install a release there, install, update or remove system software there, and manage the system log (`logs_change`, asking nobody) | The spare root is spoiled and has to be copied again. Accounts and first-time files of software installed there stay in `/etc` and `/var`. Log settings in `/etc` are shared by both roots |
| **change** | Also: start, stop and enable services, open and close ports, set a file in `/etc` back, choose the root that starts next, restart. Write recipes into the system and add or remove its recipe sources. With one root also: install, update and remove software for everyone | Recipes run as root, so a program of the account can get lasting root |

- `sudo recmcp allow prepare` or `sudo recmcp allow change` gives it for 8 hours.
  `--for 30d` and `--until-removed` are longer, `sudo recmcp allow none` takes it
  back, and `sudo recmcp allow` lists what is given.
- The grant names one account. It is a root-owned file in `/var/lib/recmcp/`: both
  roots share it, and no restored `/etc` brings it back. A rule of sudo (on
  AcornOS of doas) lets that account start the root helper and nothing else.
- The helper works out of the account's reach (in a unit of systemd; on AcornOS
  it detaches itself) and reads the grant there right before each operation. It knows the fixed list of operations,
  checks every argument itself, and takes no command lines.
- Each grant, run, stop and refusal without a grant is a line in the system log,
  and on AcornOS also in `/var/log/recmcp.log` (`root:wheel` 0640, renamed to
  `recmcp.log.1` at 1 MB).
- `prepare` installs only from the system's own recipe sources, because
  `recipe --system` reads no others. With this level a recipe the agent wrote can
  be installed for the person, not for the system, and adding a system source
  stays with the person. The level `change` gives the agent both (`put_recipe`,
  and `change_sources` with `for` `everyone`), each after a question in the chat.
- Both roots share `/etc` and `/var`. Software installed in the spare root may bring
  an account of its own, such as `postgres`, and first-time files. Those are there
  at once and stay when the root is copied again. They come from the system's
  recipes, which `prepare` does not let the agent write.
- Recipe runs a system recipe by its path: from a source folder of the system,
  from its own store, and for an update from the folder the package came from. So
  the helper refuses while somebody other than root can write to one of them, for
  instance after a person installed for everyone from a folder in their home.
- With two roots, the helper has recab save the settings in `/etc` (`recab
  settings save`) before a lasting change of services or the firewall, when it
  made none in the last hour. Where the save fails, nothing is changed. The
  person brings a save back with `sudo recab settings restore NAME`.
- **One-root installations have no `prepare`.** A change there touches the running
  system, so it needs `change`, and `allow prepare` says so.
- **Which of the two it is** takes three signs that agree: the word
  `recab.immutable` the kernel was started with, recab's file in the root, and its
  record of the installation. Where they differ nothing is changed, because one
  program would write to the running root what another takes for the spare one.

### What `change` does not reach

The helper runs as root for a caller who may be hostile, and some operations give
away more than their row in the table says. These stay with the person, and each
refusal names the command (`src/limits.rs`):

- **Services** (AcornOS has its own list and a stricter rule, `docs/acornos.md`).
  Templates, because the part after `@` goes into a command of
  root's. The parts of systemd, D-Bus, polkit, accounts, the audit and system
  logs, and everything of ours (`rec*`): they hold recmcp to its grant and write
  down what it did; recfirewall is one of these. Other programs that load
  firewall rules. Root shells. The same goes for a service that would stop one of these.
- **Services that run what a person can write.** The agent writes as that person,
  so it would decide what root does, or what the service's own account does. This
  is asked of the service, and of each one that starts, stops or is enabled along
  with it. A service that runs as the caller's own account, with no more than it
  has, may start.
- **Settings.** One file that everybody may read, that the system ships, and that
  was changed here, out of a short list: looks, sound, language, keyboard, time
  and the terminal's programs. Every other file stays with the person. It can
  decide who gets in, what root runs or who reaches the computer, and what is
  shipped can be looser than what the person made of it: the shipped
  `reclogin.conf` can let a guest in again. Of the files of software installed
  later nobody can know that beforehand. Bringing back the settings saved before an update stays with the person
  altogether, because it brings back old passwords and sudo rules in one step.
- **The passphrase and the recovery key.** `recab passphrase` takes the current
  passphrase or recovery key and the new one, and a new recovery key is shown
  once: an agent would see them and keep them in its chat, and whoever loses
  them loses the disks. So an agent never does it. The person runs
  `sudo recab passphrase`.
- **The boot loader.** `recboot refresh` writes the EFI system partition and the
  firmware's boot entries, and a fault there leaves the computer unable to start.
  It runs by itself after every proven start. `system` reads the loader, Secure
  Boot and the key (`part` `boot`), and says when the person should run it.
- **The next root.** Only one that recab finds fit to start. `--unchecked` stays
  with the person. A root that only lacks changes of the running system starts
  with `older`, after a question that names them.
- **A restart** is refused while a change is going on, also one the person started
  in a terminal: the helper takes the locks of recab, Recipe and recupdate and
  holds them until the restart. It is refused in the first two minutes after a
  start too, so that no program can keep the computer restarting.
- **The firewall** opens and closes what `recfirewall change` does: a port or a
  range, for private addresses, everyone or listed addresses. It makes no other
  rules and no forwards.

### What this does not protect

An agent in a terminal has a shell as the same account. It can call the helper
without recmcp and without any question in the chat. So **a grant means: the
agent may do all of this unasked**. The question in the chat is a courtesy and a
record, and this document never counts it as a limit.

Stopping a run needs the grant as well. A run that outlives its grant goes on to its
end, and only root stops it.

If the account can use `sudo` without a password, no level means anything. The
`system` tool then says so in its first line. An agent started with
`recagent run` has `sudo` without a password.

## 3. The tools

Twenty-seven, and two for the pages; `rules` is there only with recagent. Twelve are AcornOCI's: `show`, `find_recipes`, `read_recipe`,
`installed`, `history`, `install`, `update`, `remove`, `change_sources`, `clean_up`,
`run_status` and `stop_run`. `install`, `update`, `remove`, `history`, `change_sources` and `clean_up` get `for`: `me` or
`everyone`. For everyone `change_sources` is level `change` and asked every time
(an address must be https; a folder must be root's alone), and `clean_up` is
level `prepare` and asks nobody, and takes no `name`.

| Further tool | What it does | Level |
| --- | --- | --- |
| `system` | Facts: what this computer is, what needs attention, roots, release, services, disks, network, and the level this agent has | look |
| `logs` | Summarizes message kinds (`summary`), compares starts/times/runs (`new`), reads lines with marks/paging/kind filter/metadata (`lines`), reads context (`around`), and shows retention/top senders (`kept`) | look |
| `logs_change` | Sets journald retention (`keep`), per-service rate limits (`limit`/`unlimit`), or vacuums archived journal files (`clean_up`), without asking the person; `preview` needs no grant | prepare, and change with one root (never asks) |
| `recover` | Finishes or undoes a system change that a power cut or a crash cut off (`recipe --system recover`, never `--abandon`) | prepare, and change with one root (asked) |
| `root_changes` | What each root has that the other lacks, hand changes included, and what a copy would do | prepare |
| `prepare_root` | Fills the spare root: a copy of the running one that keeps what the spare has of its own, or the newest release. With one root: installs the newest release into the running system (`recupdate apply`), asked every time | prepare, and change with one root |
| `start_root` | Starts the spare root at the next boot, once; takes that back; or keeps the running root as the default | change |
| `undo_settings` | Sets one file in `/etc` back to what the system ships; applies at the next boot | change |
| `service` | Starts, stops, restarts, enables or disables a service | change |
| `firewall_state`, `firewall_check` | What can reach this computer and why; why a device cannot connect | look |
| `firewall_change` | Opens or closes a port (`recfirewall change`) | change |
| `put_recipe` | Puts a recipe the agent wrote into the system's own recipe folder (`local:NAME` for everyone), after Recipe validated it | change |
| `restart` | Restarts the computer | change |
| `tell_person` | Sends the person a message on their phone, once they set that up | look |
| `rules` | Sets up recagent's rules, which start an agent when something happens (section 6) | none: `sudo -n`, as in a mark |

Not here: `container`, `containerfile`, `read_file`, `write_file` and
`run_command`. An agent on the computer, or one with SSH to it, has a shell and
files already.

Not here either: a tool that runs any command as root or writes any file in
`/etc`. That would make the levels pointless. Editing settings comes when recab
keeps a history of `/etc` with an undo for each change.

## 4. How an agent works with it

The server's `instructions` (`src/instructions.rs`), which a host gives to the agent
at the start, stay under 2 KB. Their first two lines stand on their own in 512
characters, because some hosts show no more: what this computer is, that its
software comes through Recipe and these tools, whether it has two roots or one,
and that `system` is the first call. The rest says:

1. Read `system` first. It names what needs attention.
2. Change the spare root, not the running one. Nothing there is active until the
   computer starts into it.
3. A copy keeps what the spare root has of its own. Where both roots changed
   the same thing differently, the person says which side stays.
4. `/etc` and `/home` are shared. Going back to the other root does not undo a
   setting or bring back a file.
5. After a restart, read `system` again and compare.

On a one-root installation 2 to 4 are replaced by the fact that a change for
everyone is made in the running system, after a question.

Every refusal names the way on. Without a grant, it gives the person the exact
command.

**An update, start to end:** `system` shows a newer release. `prepare_root`
installs it into the spare root and follows the run. recab then starts that root
once, at the next boot. The agent reports, and the person restarts when it suits
them. If the new root does not start well, recab goes back by itself. A kernel
that hangs very early still needs the power button.

## 5. When it asks

- **look**: as on AcornOCI. Each install, update or removal of the person's own
  software is a question.
- **prepare**: no question for each change, because the grant was the yes and the
  result can be thrown away. One thing no grant covers: accepting an initramfs
  without the unlock step of an encrypted installation (`allow_no_unlock`). The
  tools and root's helper refuse it and name the command, and the person runs it
  with sudo in a terminal.
- **change**: always a question, with the facts. Stopping SSH, closing its port or
  the connection in use says so in the question.
- **Nobody there**, as in a scheduled job: `prepare` works, on two roots. What needs a question is
  refused and goes into the report, so an unattended agent never restarts the
  computer or touches a service.

Each run records the account, the level and whether a person was asked; the last is
what the caller says. recweb shows the same runs.

## 6. What recagent runs

recagent (the superproject's `docs/ai-accounts.md`, section 14) watches for
events and starts agents with nobody signed in, while no recmcp server runs. It
runs two commands of recmcp as children, so that the code exists once.

- `recmcp events`, as root or an account that may read the system's log: one JSON
  line per event (`event`, `at`, `data` as the MCP stream sends it), first what
  holds already with `"held":true`, then what is new, until standard input
  closes (status 0). Status 1 when the log is closed to the account.
- `recmcp tell --user NAME`, as root: the message on standard input, at most 1000
  characters, to the account's ntfy channel. recagent sends "started" and "ended"
  with it, so a misled agent cannot leave them out. Status 0 sent, 3 no channel
  set up, 1 failed. It takes 15 seconds at most.

Neither needs root's helper or a grant: `events` only reads, and `tell` sends only
where the person set it up.

The tool `rules` is how an agent sets up recagent's rules (`what`: `add`, `show`,
`try`, `remove`, `off`, `on`). It is offered only where recagent is there when the
server starts. recmcp keeps nothing of them: recagent decides and
refuses. A rule needs root through `sudo`, which a mark has, and nobody is asked;
it does not go through root's helper or recmcp's levels. Where `sudo -n` refuses,
the answer is the command the person types.
