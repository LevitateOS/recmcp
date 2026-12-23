---
name: change-with-recab
description: Change the system on a computer with two roots the safe way. Copy the running root to the spare one, change the spare one, start it, check it, and go back if it is wrong. Use for any change to the system itself.
---

# Change the system with recab

recab keeps two roots, A and B. The running root is read-only. The other, the spare, is where changes go. The running system stays as it is until the person starts into the spare root. `system(part="roots")` says which is which.

## Steps

1. Read first: `system()`. Its first lines say your level and until when. The steps below need `prepare` for 1 to 3 and `change` for 4 to 6; the person gives them with `sudo recmcp allow prepare` or `sudo recmcp allow change`.
2. Copy: `prepare_root(what="copy")` makes the spare root a copy of the running one. It returns a run: follow it with `run_status(run="...", wait_secs=30)`.
3. Change the spare root:
   - software: `install(names=["micro"], for="everyone")`, `update(for="everyone")` or `remove(names=["micro"], for="everyone")`;
   - a whole new release: see `update-the-system`.
4. Start it once: `start_root(what="next")`, then `restart()`. The person is asked for both and told who is signed in.
5. Check after the start: `system()` first lists what needs attention. `logs(time="boot", importance=3)` shows errors since the start. A root that starts well becomes the default by itself once startup finished with nothing new failing. `start_root(what="keep")` makes the running root the default at once.
6. Go back: from the new root, `start_root(what="next")` and `restart()` start the other root, the old system. That works until the next copy or update of the spare root. Before the restart, `start_root(what="cancel")` takes the choice back.

## When the start goes badly

The one after it goes back to the old root by itself. `system` then lists `root_fell_back` among what needs attention. See `update-the-system`.

## Facts

- After a change has started and become the default, the spare root holds the previous system: the way back. `prepare_root(what="copy")` and `prepare_root(what="update")` overwrite it, and the previous system is gone. When to do that is the person's choice: at once, after the new root has settled, or just before the next change.
- `install`, `update` or `remove` with `for` `everyone` on a spare root that holds the previous system pauses and changes nothing (`other_root_behind`). `run_status` says what the spare root does not have. `prepare_root(what="copy")` first, then the same call. Going on without the copy is for the person, in a terminal: `sudo recipe --system install NAME --without-copy`.
- Software for the person alone, `install` without `for` `everyone`, goes into their own store. It needs no spare root and no restart.
- Both roots share `/etc` and `/home`. Going back undoes no setting and brings back no file. `undo_settings(path="/etc/chrony.conf")` sets one file back to what the system ships, at the next start. The changed file is moved aside, not deleted.
- Before the first lasting change of services (`enable`, `disable`) or of the firewall, the settings in `/etc` are saved by themselves. `sudo recab settings restore NAME` brings them back, all of `/etc` as it was; `sudo recab status` lists the names. The person runs it.
- Before editing files in `/etc` by hand with `sudo`, run `sudo recab settings save`.
- Software installed in the spare root may bring accounts and first-time files of its own into `/etc` and `/var`. They stay when the root is copied again.
- `prepare_root(what="copy", discard=true)` throws away what somebody changed in the spare root by hand. The person is asked.
- `prepare_root(what="copy", fresh=true)` makes the spare root's file system anew, when it is broken or not this installation's: everything on it is erased. The person is asked, whatever the grant.
- `prepare_root(what="update", allow_no_unlock=true)` accepts a release initramfs without the unlock step. On an encrypted installation the spare root then does not start unless the person replaces its initramfs first, so use it only when the person says they will. The person is asked, whatever the grant.
- `recab status` shows the roots from a shell; `recab compare` says how alike they are.
- With one root there is no spare: `install` with `for` `everyone` changes the running system, after the person says yes.
