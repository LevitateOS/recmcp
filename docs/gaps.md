# What recmcp does not do yet on a full system

Written 2026-12-20, from the commands of the rec* programs that administer an
installed system (Recipe, recab, recupdate, recboot), held against the tools of
the full-system build and the rows of the helper's `TABLE` (`src/helper.rs`).
Each gap below is something that still needs `sudo` in a terminal: an agent
cannot do it through recmcp at any level.

Not looked at: reclogin, recguest and the programs of the installer (recpart,
recstrap, reciso).

## Recipe, for everyone

1. **Sources for everyone.** `change_sources` adds, removes and refreshes the
   sources of the agent's own account only: it takes no `for`. Software for
   everyone comes only from the system's own sources, so a new source for
   everyone still takes `sudo recipe source add`. `put_recipe` covers one case,
   one recipe file put into the system's own folder; a source at an address, or
   a folder of recipes, is not covered.
2. **A system change that was cut off.** After a power cut or a crash,
   `recipe --system recover` finishes or undoes it. recmcp has nothing for it.
3. **Cleaning up for everyone.** `clean_up` deletes the downloads, build
   material and logs of the agent's own account only.
4. **History.** The operation `recipe.history` is in `src/ops/recipe.rs`, but no
   tool reaches it, also not for the agent's own account.

## recupdate

5. **Updating a computer with one root.** The operation `release.apply`
   (`recupdate apply`) is in `src/ops/system.rs`, but no tool calls it and it is
   no row of the helper's `TABLE`. `prepare_root` works with two roots only. So
   a computer with one root cannot be updated through recmcp at all.

## recab

6. **The passphrase and the recovery key** of an encrypted installation
   (`recab passphrase`). Nothing in recmcp.
7. **A new filesystem for the spare root**, when it is broken or not this
   installation's (`recab copy --fresh`, `recab update --fresh`). `prepare_root`
   has no such choice.
8. **`recab update --allow-no-unlock`**, for an encrypted installation whose
   initramfs the person replaces before the first start. Nothing in recmcp.

## recboot

9. **Everything.** recmcp cannot even read what recboot shows: the loader on the
   EFI system partition, whether Secure Boot is on, and whether the system's key
   is enrolled. `recboot refresh` is not there either.

## Left out on purpose

These are no gaps: `docs/full-systems.md` ("What `change` does not reach") and
the comment above `TABLE` say why they stay with the person.

- `recab settings restore`, which brings back a whole /etc with its passwords,
  accounts and sudo rules.
- `recab boot-other --unchecked`, which starts a root that recab found broken.
- `undo_settings` for any file outside the short list of looks, sound, language,
  keyboard, time and the terminal's programs.

## No general way

The container build has `run_command` and `write_file`: any command, as the
container's ordinary account, asked for each one or once for an hour. The
full-system build has nothing like it, as root or otherwise. So on a full system
each thing an agent may do as root is one tool, and whatever has no tool needs
`sudo`.
