---
name: change-with-recab
description: Change the system on a computer with two roots the safe way. Change the spare root, start it, check it, and go back if it is wrong. Use for any change to the system itself.
---

# Change the system with recab

recab keeps two roots, A and B. The running root is read-only. The other, the spare, is open: changes go there, and the running system stays as it is until the computer starts into it. `system(part="roots")` says which is which.

Change the spare root, copy whenever you want both alike, start the spare root to use it. A broken spare root is reset with a clean copy.

## Steps

1. Read first: `system()`. Its first lines say your level and until when. Changing and copying need `prepare`, starting needs `change`; the person gives them with `sudo recmcp allow prepare` or `sudo recmcp allow change`.
2. Change the spare root:
   - software: `install(names=["micro"], for="everyone")`, `update(for="everyone")` or `remove(names=["micro"], for="everyone")`;
   - a whole new release: see `update-the-system`.
3. Start it once: `start_root(what="next")`, then `restart()`. The person is asked for both and told who is signed in.
4. Check after the start: `system()` first lists what needs attention. `logs(time="boot", importance=3)` shows errors since the start. A root that starts well becomes the default by itself once startup finished with nothing new failing. `start_root(what="keep")` makes the running root the default at once.
5. Go back: from the new root, `start_root(what="next")` and `restart()` start the other root, the old system. Before the restart, `start_root(what="cancel")` takes the choice back.

## Copy

`prepare_root(what="copy")` makes the spare root an exact copy of the running one. When that erases something only the spare root has, the call changes nothing and lists it: `yes=true` copies all the same, and `prepare_root(what="merge")` keeps it. It returns a run: follow it with `run_status(run="...", wait_secs=30)`. `root_changes(plan=true)` says first what a merge would do.

- Where both roots changed the same thing differently, a merge changes nothing and lists the clashes. Ask the person which side to keep, then call `prepare_root(what="merge", take_a=["package:micro"], take_b=["file:/usr/share/x"])` with their choice.
- A spare root that is damaged or cannot be read: `prepare_root(what="copy", fresh=true)` makes its filesystem anew.

## When the spare root lacks changes

`start_root(what="next")` then refuses once and lists them. Copy first, or `start_root(what="next", older=true)` starts it as it is, if the person wants that.

## When the start goes badly

The one after it goes back to the old root by itself. `system` then lists `root_fell_back` among what needs attention. See `update-the-system`.

## Facts

- After a change has started and become the default, the spare root holds the previous system: the way back. A copy or update overwrites it.
- Software for the person alone, `install` without `for` `everyone`, goes into their own store. It needs no spare root and no restart.
- Both roots share `/etc` and `/home`. Going back undoes no setting and brings back no file. `undo_settings(path="/etc/chrony.conf")` (on AcornOS `/etc/chrony/chrony.conf`) sets one file back to what the system ships, at the next start. The changed file is moved aside, not deleted.
- Before the first lasting change of services (`enable`, `disable`) or of the firewall, the settings in `/etc` are saved by themselves. `sudo recab settings restore NAME` brings them back, all of `/etc` as it was; `sudo recab status` lists the names. The person runs it.
- Before editing files in `/etc` by hand with `sudo`, run `sudo recab settings save`.
- Software installed in the spare root may bring accounts and first-time files of its own into `/etc` and `/var`. They stay when the root is copied again.
- `prepare_root(what="update", allow_no_unlock=true)` changes nothing: it answers with the command for the person. It accepts a release initramfs without the unlock step, so an encrypted spare root does not start unless the person replaces its initramfs first.
- `recab status` shows the roots from a shell, `sudo recab changes` what each has of its own, and `recab compare` how alike they are.
- With one root there is no spare: `install` with `for` `everyone` changes the running system, after the person says yes.
