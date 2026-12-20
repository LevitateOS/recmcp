# What recmcp does not do yet on a full system

Written 2026-12-20, from the commands of the rec* programs that administer an
installed system (Recipe, recab, recupdate, recboot), held against the tools of
the full-system build and the rows of the helper's `TABLE` (`src/helper.rs`).
Each gap below is something that still needs `sudo` in a terminal: an agent
cannot do it through recmcp at any level.

Not looked at: reclogin, recguest and the programs of the installer (recpart,
recstrap, reciso).

## recab

1. **The passphrase and the recovery key** of an encrypted installation
   (`recab passphrase`). Nothing in recmcp.
2. **A new filesystem for the spare root**, when it is broken or not this
   installation's (`recab copy --fresh`, `recab update --fresh`). `prepare_root`
   has no such choice.
3. **`recab update --allow-no-unlock`**, for an encrypted installation whose
   initramfs the person replaces before the first start. Nothing in recmcp.

## Left out on purpose

These are no gaps: `docs/full-systems.md` ("What `change` does not reach") and
the comment above `TABLE` say why they stay with the person.

- `recab settings restore`, which brings back a whole /etc with its passwords,
  accounts and sudo rules.
- `recab boot-other --unchecked`, which starts a root that recab found broken.
- `recboot refresh`, which puts a newer systemd-boot on the EFI system partition
  and writes the firmware's boot entries. Decided, 2026-12-21: it runs by itself
  after every start that proved good (`recboot-refresh.service`), and writing the
  partition and the firmware can leave the computer unable to start, which is
  more than `change` may risk. The agent can read what it would act on (`system`
  with `part` `boot` names a newer loader and a missing firmware file); the person
  runs `sudo recboot refresh`.
- `undo_settings` for any file outside the short list of looks, sound, language,
  keyboard, time and the terminal's programs.

## No general way

The container build has `run_command` and `write_file`: any command, as the
container's ordinary account, asked for each one or once for an hour. The
full-system build has nothing like it, as root or otherwise. So on a full system
each thing an agent may do as root is one tool, and whatever has no tool needs
`sudo`.
