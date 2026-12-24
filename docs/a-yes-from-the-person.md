# A yes that root's helper can trust

Design, 2026-12-24. The owner chose A on 2026-12-24, and it is built. Found by
reading the code, not by trying it on a system.

## What is wrong

Four things were asked about even where a grant covered them, because they cannot
be undone:

| Option | On | What is lost |
| --- | --- | --- |
| `discard` | `recab.copy`, `recab.update` | What was changed by hand in the spare root |
| `fresh` | `recab.copy`, `recab.update` | Everything on that partition, also what is not ours |
| `allow_no_unlock` | `recab.update` | An encrypted spare root does not start |
| `allow_no_unlock` | `release.apply` (one root) | The encrypted computer does not start |

**Only the server asked.** `need()` (`src/ask.rs`) showed the question. The helper
(`src/helper.rs`) listed these options in `TABLE` as ordinary arguments, at the
level `prepare` (`release.apply`: `change`), and `carry_out` ran them once the
grant and its other checks held. It never looked at whether anybody was asked. So
a program of an account with that grant could send this, and nobody saw a question:

    {"op":"recab.copy","args":{"discard":true},"by":"agent"}

With `"confirmed_by":"person"` added, the log even said that the person confirmed
it. `docs/full-systems.md` says openly that a grant means "unasked". These four
were the exceptions it made, and they were exceptions in the chat only.

## Can the helper know?

**Not from anything the account sends.** The agent, its chat program and recmcp's
server all run as the person's account. A token, a signature or a click that one
of them can make, any program of that account can make too.

**Yes, from something only the person has: their password,** typed to a program
that root runs. That is what `sudo` in a terminal already is.

Two limits hold for every design here:

- **An agent started with `recagent run` has `sudo` without a password.** It can
  run `sudo recab copy --discard-changes` or `sudo recipe --system install NAME
  --without-copy` itself. The owner chose that on 2026-12-21. So "the person is
  always asked" can only be true for an agent outside a mark.
- A program of the account can still capture the password as it is typed, or use
  a `sudo` that the same terminal remembers. That is as safe as `sudo` is today.

## The two ways

**A. The terminal is the yes.** The helper stops accepting the four. The tools keep
the options, and answer with what would be lost and the exact command, such as
`sudo recab copy --discard-changes`. The person runs it and types their password.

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

These options are rare, and B needs A underneath it anyway. B can be added later,
if going to the terminal turns out to be a nuisance.

**The existing options, with A**

1. `src/helper.rs`: take `discard`, `fresh` and `allow_no_unlock` out of `TABLE`, and
   add them to the list of what is not there on purpose.
2. `src/ask.rs`, `src/tools/system.rs`: no question for them. The answer has the same
   facts as the question had, and the command.
3. The log: `confirmed by person` becomes `caller says confirmed by person`.
4. `README.md`, `docs/full-systems.md` and the skills say so.

**The same for a choice of sides.** `recab.combine` brings both roots' changes
together. Where both changed the same thing, the side that is not chosen is lost
from the spare root. So `take_a` and `take_b` are in the helper's list too, and
`prepare_root` with `take` answers with both sides and the `sudo recab combine
--take …` command. A combine without a clash loses nothing, and stays under
`prepare`. In the web console the person chooses the sides themselves
(`By::Browser`, an administrator's session, which never goes through the helper),
as they can with `discard` there.

**`without_copy`, with A:** it stays out of recmcp, as now. Recipe copies by itself
before a change when the spare root is only behind and `copy_when` is
`before-change`. It pauses (exit 21, `other_root_behind`) when it is set to wait
some days, when both roots have changes of their own, or when recab cannot tell. The
agent then gets Recipe's facts and the ways on: `prepare_root` with `what` `copy`
when the spare root is only behind, `combine` when both have changes (with a
release in the spare root, started from there first; with a release in each, or
when recab cannot tell, the person's `sudo recab copy --discard-changes`), or the
person's `sudo recipe --system … --without-copy`. A window (B) is the only way to
have that last one in recmcp with a guarantee. Then `install`, `update` and `remove`
for everyone take `without_copy`, the helper opens the window for it, and only after
the password passes `--without-copy` to Recipe.

## What stays as it is

- **The level `change`.** Its questions (services, firewall, restart, starting the
  other root) are also only the server's. A password for each would undo what the
  grant is for.
- **A plain `prepare_root` `copy`** asks nobody, in the chat or in the helper. It
  overwrites the previous system, which is the way back, and is refused when the
  spare root has changes of its own.
- **`older` of `recab.boot-other`** (start a spare root that lacks changes) **and
  `recab.copy-when`** are of the level `change`, with a question from the server.

Decided by the owner, 2026-12-24: a plain copy over the previous system asks nobody; the `prepare` grant is the yes.
