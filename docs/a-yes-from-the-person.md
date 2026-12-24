# A yes that root's helper can trust

Design, 2026-12-24. The owner chose A on 2026-12-24, and it is built. Found by
reading the code, not by trying it on a system.

## What is wrong

An option that leaves a computer that does not start was asked about even where
a grant covered it:

| Option | On | What is lost |
| --- | --- | --- |
| `allow_no_unlock` | `recab.update` | An encrypted spare root does not start |
| `allow_no_unlock` | `release.apply` (one root) | The encrypted computer does not start |

**Only the server asked.** `need()` (`src/ask.rs`) showed the question. The helper
(`src/helper.rs`) listed the option in `TABLE` as an ordinary argument, and
`carry_out` ran it once the grant and its other checks held. It never looked at
whether anybody was asked. So a program of an account with that grant could send
it, and nobody saw a question. With `"confirmed_by":"person"` added, the log even
said that the person confirmed it.

The spare root is different: it is open, and the `prepare` grant is enough to copy
over it, also with a side for each clash (`take_a`, `take_b`) or as a clean copy
(`fresh`).

## Can the helper know?

**Not from anything the account sends.** The agent, its chat program and recmcp's
server all run as the person's account. A token, a signature or a click that one
of them can make, any program of that account can make too.

**Yes, from something only the person has: their password,** typed to a program
that root runs. That is what `sudo` in a terminal already is.

Two limits hold for every design here:

- **An agent started with `recagent run` has `sudo` without a password.** It can
  run `sudo recab update --allow-initramfs-without-unlock` itself. The owner chose
  that on 2026-12-21. So "the person is always asked" can only be true for an
  agent outside a mark.
- A program of the account can still capture the password as it is typed, or use
  a `sudo` that the same terminal remembers. That is as safe as `sudo` is today.

## The two ways

**A. The terminal is the yes.** The helper stops accepting the option. The tools
keep it, and answer with what would happen and the exact command, such as
`sudo recab update --allow-initramfs-without-unlock`. The person runs it and types
their password.

- Costs the person: a terminal and a password, where a click in the chat was
  enough. The agent cannot follow it as a run, and reads `system` afterwards.
- Costs us: less code than now. It works the same on a desktop and over SSH.
- It is what `--unchecked`, `recab passphrase` and `settings restore` already do.

**B. A password window.** The helper has polkit ask for the person's password, in a
window whose words root makes from the checked arguments. No remembered answer.

- Costs the person: a password each time, but no terminal.
- Costs us: a polkit action, a longer wait in the helper, and a check of the grant
  and the system after the answer. A new file, so it needs a system release and
  cannot come as an update of recmcp alone.
- There is no window on EmberOS, over SSH or with nobody there. Those still need A.
- Not tried: a window asked for by a root service, on a real desktop.

## Recommendation: A

The option is rare, and B needs A underneath it anyway. B can be added later, if
going to the terminal turns out to be a nuisance.

**With A**

1. `src/helper.rs`: take `allow_no_unlock` out of `TABLE`, and add it to the list of
   what is not there on purpose.
2. `src/ask.rs`, `src/tools/system.rs`: no question for it. The answer has the same
   facts as the question had, and the command.
3. The log: `confirmed by person` becomes `caller says confirmed by person`.
4. `README.md`, `docs/full-systems.md` and the skills say so.

## What stays as it is

- **The level `change`.** Its questions (services, firewall, restart, starting the
  other root) are also only the server's. A password for each would undo what the
  grant is for.
- **A `prepare_root` `copy`** asks nobody, in the chat or in the helper.
