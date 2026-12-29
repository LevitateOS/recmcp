# What still needs you

On a full system an agent can do most things through recmcp's tools. These stay
with the person at a terminal, with `sudo` (on AcornOS `doas`). The programs of
the installer, reclogin and recguest have no tools here either.

## Left out on purpose

These are no gaps: `docs/full-systems.md` ("What `change` does not reach") and
the comment above `TABLE` say why they stay with the person.

- `recab settings restore`, which brings back a whole /etc with its passwords,
  accounts and sudo rules.
- `recab settings save`: no tool; the helper takes one by itself before the
  first lasting change of services or the firewall.
- `recfirewall load`, after an edit of `/etc/recfirewall.toml` by hand
  (`firewall_change` writes and loads by itself), and `recfirewall hold`, which
  only the init system starts.
- `recab boot-other --unchecked`, which starts a root that recab found broken.
  (`--older`, which starts a sound root that lacks changes, is `start_root` with
  `older`.)
- `recab passphrase` (and `--recovery-key`). Never an agent: it takes the
  current passphrase or recovery key and the new one, and a new recovery key is shown once, so the agent would see it and it
  would stay in its chat. Whoever loses these loses the disks. The person runs
  `sudo recab passphrase`.
- `recboot refresh`, which puts a newer systemd-boot on the EFI system partition
  and writes the firmware's boot entries. It runs by itself after every start
  that proved good (`recboot-refresh.service`), and writing the partition and
  the firmware can leave the computer unable to start, which is more than
  `change` may risk. The agent can read what it would act on (`system`
  with `part` `boot` names a newer loader and a missing firmware file); the person
  runs `sudo recboot refresh`.
- `undo_settings` for any file outside the short list of looks, sound, language,
  keyboard, time and the terminal's programs.
- Deleting single log lines or emptying the system log: journald has no way to
  delete individual lines, and `logs_change(action="clean_up")` always keeps the
  active journal file.

## On AcornOS

`docs/acornos.md` says how recmcp works there. What stays:

- recagent is on AcornOS too. Where it is not installed, no agent starts by itself
  and there is no `rules`: an alert reaches an agent only while its chat is open.
- The sender of a log line is not verified there: any account can write a line
  that looks like a service's. recmcp takes no alert (`service_failed`,
  `log_flood`, `log_new_error`) from the log for that reason.
- `logs_change` is not supported on AcornOS: BusyBox syslogd has no journald
  drop-ins or per-service rate limits. `summary`, `new` (with a time or run id),
  `lines` (including `kind` and single-line `at`), `around` and `kept` work from
  `/var/log/messages*` with unverified senders.
- OpenRC does not mark a service whose start by hand failed, so recmcp takes it
  from a service that leaves `starting` without being up. A start cancelled with
  Ctrl-C counts too, and one that failed while nobody listened is not told.
- With one root, `stopped-or-failed` does not say whether a service failed to
  start or somebody stopped it.
- The log has no word for an earlier start of the computer, and BusyBox cuts a
  line at 255 bytes.
- A second restart within a day of a fallback can tell `root_fell_back` again.
- A service script somebody wrote by hand stays with the person:
  `doas rc-service NAME start`.
- A root that fails before recab runs, in the initramfs, leaves no
  `fell-back.json`, so there is no `root_fell_back` for it.
- Whoever has one root has no `prepare`, as on the other systems: a change for
  everyone is made in the running system, with `change`.

## No general way

The container build has `run_command` and `write_file`: any command, as the
container's ordinary account, asked for each one or once for an hour. The
full-system build has nothing like it, as root or otherwise. So on a full system
each thing an agent may do as root is one tool, and whatever has no tool needs
`sudo`.
