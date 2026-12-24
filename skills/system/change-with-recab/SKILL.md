---
name: change-with-recab
description: Change the system on a computer with two roots the safe way. Copy the running root to the spare one, change the spare one, start it, check it, and go back if it is wrong. Use for any change to the system itself.
---

# Change the system with recab

recab keeps two roots, A and B. The running root is read-only. The other, the spare, is where changes go. The running system stays as it is until the person starts into the spare root. `system(part="roots")` says which is which.

## Steps

1. Read first: `system()`. Its first lines say your level and until when. The steps below need `prepare` for 1 to 3 and `change` for 4 to 6; the person gives them with `sudo recmcp allow prepare` or `sudo recmcp allow change`.
2. Copy, when you want a fresh start: `prepare_root(what="copy")` makes the spare root a copy of the running one. It returns a run: follow it with `run_status(run="...", wait_secs=30)`. It refuses when the spare root has changes of its own, see below. Without this step, a change of software first copies by itself when the spare root is only behind and `copy_when` is `before-change`, and says that the older system is gone. Otherwise Recipe pauses and changes nothing when the spare root lacks something of the running one: copy when it is only behind, or combine when both have changes, and make the change again. Going on without the copy is the person's choice, with `sudo recipe --system install micro --without-copy` in a terminal.
3. Change the spare root:
   - software: `install(names=["micro"], for="everyone")`, `update(for="everyone")` or `remove(names=["micro"], for="everyone")`;
   - a whole new release: see `update-the-system`.
4. Start it once: `start_root(what="next")`, then `restart()`. The person is asked for both and told who is signed in.
5. Check after the start: `system()` first lists what needs attention. `logs(time="boot", importance=3)` shows errors since the start. A root that starts well becomes the default by itself once startup finished with nothing new failing. `start_root(what="keep")` makes the running root the default at once.
6. Go back: from the new root, `start_root(what="next")` and `restart()` start the other root, the old system. That works until the next copy or update of the spare root. Before the restart, `start_root(what="cancel")` takes the choice back.

## When each root has changes of its own

`system(part="roots")` says whether the spare root is `ahead`, `behind` or both roots have changes. `root_changes()` lists them, with the files changed by hand. Nothing of the spare root is overwritten without somebody saying so.

- Keep both: `prepare_root(what="combine")` makes the spare root a copy of the running one and puts back what only the spare root had. `root_changes(plan=true)` says what it would do first. Where both changed the same thing it clashes, and the call changes nothing: show the person both sides. `prepare_root(what="combine", take=[{"root": "A", "id": "package:micro"}])` with their choice for each answers with the command, which they run with sudo in a terminal. A combine that was cut off is finished by `prepare_root(what="combine")`.
- Keep only the running system: `prepare_root(what="copy", discard=true)` answers with what only the spare root has, programs and files changed by hand, which would be lost, and with the command for the person.
- Keep only the spare root's: start it, `start_root(what="next")`. When it lacks changes of the running system, that is refused; `start_root(what="next", older=true)` starts it all the same, without them, and the person is asked. The running root stays as it is.

## When the start goes badly

The one after it goes back to the old root by itself. `system` then lists `root_fell_back` among what needs attention. See `update-the-system`.

## Facts

- After a change has started and become the default, the spare root holds the previous system: the way back. `prepare_root(what="copy")` and `prepare_root(what="update")` overwrite it, and the previous system is gone. With `copy_when` `before-change` the next change of software does it by itself.
- Software for the person alone, `install` without `for` `everyone`, goes into their own store. It needs no spare root and no restart.
- Both roots share `/etc` and `/home`. Going back undoes no setting and brings back no file. `undo_settings(path="/etc/chrony.conf")` sets one file back to what the system ships, at the next start. The changed file is moved aside, not deleted.
- Before the first lasting change of services (`enable`, `disable`) or of the firewall, the settings in `/etc` are saved by themselves. `sudo recab settings restore NAME` brings them back, all of `/etc` as it was; `sudo recab status` lists the names. The person runs it.
- Before editing files in `/etc` by hand with `sudo`, run `sudo recab settings save`.
- Software installed in the spare root may bring accounts and first-time files of its own into `/etc` and `/var`. They stay when the root is copied again.
- No grant covers `discard`, `take`, `fresh` and `allow_no_unlock`. The call changes nothing and answers with what would be lost and the command. Give the person both; they run it with sudo in a terminal. Then read `system()`.
- `prepare_root(what="copy", fresh=true)`: making the spare root's file system anew, when it is broken or not this installation's. Everything on it is erased.
- `prepare_root(what="update", allow_no_unlock=true)`: accepting a release initramfs without the unlock step. On an encrypted installation the spare root then does not start unless the person replaces its initramfs first.
- A change that was dropped with `--discard-changes` stays dropped: Recipe does not put it into a root again.
- `copy_when(when="days", days=7)` copies over a spare root that is only behind after 7 days, instead of right before the next change. Until then a change of software pauses. `copy_when(when="before-change")` is the default. The person is asked, and it needs `change`.
- `recab status` shows the roots from a shell, `sudo recab changes` what each has of its own, and `recab compare` how alike they are.
- When a change for everyone ends with exit code 21 because Recipe paused, nothing was changed. The answer and `run_status` give Recipe's facts and the way on for this case: a copy, a combine, starting the other root first, or a command for the person. Follow it, then make the same call again.
- With one root there is no spare: `install` with `for` `everyone` changes the running system, after the person says yes.
