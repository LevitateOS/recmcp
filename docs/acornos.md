# recmcp on AcornOS: OpenRC and doas

How recmcp works where OpenRC runs the computer and doas gives root's rights.
The tools, the levels (`prepare`, `change`, `none`), the 8 hours and the helper's
fixed list of operations (`TABLE` in `src/helper.rs`) are the same as on the
systemd systems; `full-systems.md` describes them. What differs is what stands
under them. recmcp finds out when it runs what it stands on (`src/host.rs`), so
it is one program for all systems.

## Words

Every command that a person is told to type is made in `src/host.rs`, so AcornOS
says `doas`, `rc-service` and `rc-update`, and the other systems `sudo` and
`systemctl`. The tool descriptions, the instructions and the skills get the same
treatment when they are handed out.

## Permission: `doas recmcp allow change`

- The grant file is the same as elsewhere. The rule is in
  `/etc/doas.d/recmcp-UID.conf`:
  `permit nopass NAME as root cmd /usr/bin/recmcp args root-helper`.
- recmcp starts the helper with `doas -n`. Only in a mark of recagent's (the
  control group of an AI it runs) it uses `sudo -n`, if sudo is there, so that
  recagent notices it. No rule is needed for that: recagent gives
  administrators sudo there, and only administrators can have a mark.
- This rule wins over the password rule in `/etc/doas.conf`. Other arguments, no
  arguments and another account are refused.
- The helper learns who asks from `DOAS_USER` or `SUDO_UID`. Each tool sets its
  own, but may pass on the other one, so exactly one of them must be set.
- One faulty file in `/etc/doas.d` stops doas for everybody. So the rule is
  checked with `doas -C` under a name doas does not read, and renamed after that.

## Root's helper without systemd

On systemd each change runs in a unit, out of the caller's reach. OpenRC has no
such thing, and through doas the caller's limits on files, the umask and ignored
signals reach the helper, so a caller could break a change halfway.

So the helper detaches itself before it reads the request (`src/apart.rs`):

- a process and session of its own, with no terminal, open files or variables of
  the caller;
- limits, priority, signals and umask set to those of the system's first process,
  and its own control group where there are any;
- it compares itself with process 1, and refuses if something still differs.

No service of root's runs all the time for this, and nothing listens. After that
the way is the same: grant, one lock, checks, grant again, change. After 60
seconds a service change goes on by itself, and other changes of the system are
refused until it has ended.

## Services

- **Listing** reads OpenRC's own files (`src/openrc.rs`): the state, and the
  runlevel a service starts in. No script is run for it. Services are shown by
  their OpenRC names. The state `failed` comes with `crashed` or `start-failed`.
  `stopped-or-failed` says that the service starts with the computer and does not
  run now; with one root nothing tells whether it failed to start or somebody
  stopped it.
- **Changing** uses `rc-service NAME start|stop|restart` and
  `rc-update add|del NAME default`. `sshd` and `sshd.service` both work as a name.
  `start` of a crashed service restarts it, because OpenRC still has it as
  started.
- **Kept for the person:** everything in the runlevels `sysinit`, `boot` and
  `shutdown`, and `syslog`, `klogd`, `dbus`, `elogind`, `polkit`, `auditd`,
  `crond`, `local`, `udev*`, `user*` and `rec*`. `rec*` holds recfirewall too.
  Services that start or stop along with one are checked too.
- **Stricter than on systemd:** an OpenRC service is a shell script, and nobody
  can tell for certain what a script will run. So the helper takes only services
  that came with AcornOS, unchanged, or with software installed for everyone. It
  refuses one that names a file a person can write. A service somebody wrote by
  hand stays with the person: `doas rc-service NAME start`.
  With one root there is no shipped copy to compare with. There, a service of the
  base must be root's alone and name no such file.

## The log

- `logs` reads `/var/log/messages` and the older files beside it: `summary`, `new`
  (with a time or run id), `lines` (with `service`, `time`, `importance`, `text`,
  `kind`, `before`/`after` and single-line `at`), `around`, and `kept`. Both roots
  share them. The lines carry no year; it is worked out from the order of the
  files and their dates.
- `logs_change` is refused cleanly on AcornOS: BusyBox syslogd has no journald
  settings or per-service rate limits.
- `time` takes `boot`, `today`, `yesterday`, `-1h`, `2 hours ago`, a date, or a
  date and time. Earlier starts of the computer have no word of their own
  (`previous` and `start:-N` are refused).
- A line need not arrive whole: BusyBox cuts one at 255 bytes.
- The name before a line is what its sender called itself. It is not verified.
- The image keeps 5 older files of 10 MB and runs `klogd`, so that what the
  kernel says is there too.
- Only the group `wheel`, the administrators, may read it. Another account is
  told so. The way to give access would be to make it an administrator, so recmcp
  does not suggest that.
- Any account can write lines into this log, also false ones. So recmcp's own
  record of grants, changes and refusals is in `/var/log/recmcp.log`, which only
  root writes. It is `root:wheel` with mode 0640, its lines have the full date and
  zone, and at 1 MB it is renamed to `recmcp.log.1`.

## The alerts

Neither is taken from the log, because anybody could make one up there.
`log_flood` and `log_new_error` are not offered on AcornOS for the same reason.

- **`service_failed`** comes from OpenRC's state in `/run/openrc`: at once for a
  service that did not start, when the computer (or a runlevel) started or later
  by hand, and within about a minute for one whose program is gone. `result` is
  `start-failed` or `crashed`. OpenRC does not mark a service whose start by hand
  failed, so recmcp sees it leave `starting` without being up. A start cancelled
  with Ctrl-C, or stopped by a dependency that failed, counts too. One that only
  waits for an inactive service does not, and one that failed while nobody
  listened is not told. `failed_at` is when it was seen. There is no cursor:
  after a broken connection, the failures that OpenRC still holds are told.
- **`root_fell_back`** comes from recab's file `/var/lib/recab/fell-back.json`,
  written before recab restarts or goes back: which root, which one it goes back
  to, how and when. The kernel's buffer, where recab also says it, is empty after
  the restart. `system` reads the same file. A root that fails before recab runs,
  in the initramfs, leaves no such file. The systemd systems read this file too,
  and the journal for an older recab. AcornOS keeps no list of its starts, so
  there a fallback counts as news for a day, and a second restart on that day can
  tell it again.

As on the other systems, an alert reaches an agent whose chat is open.
`recagent rules` starts an agent by itself: recagent runs `recmcp events` as the
account `recagent-events`, which has no rights.

## Connecting an agent program

AcornOS has no user units, so a script in `/etc/profile.d` runs
`recmcp connect --quiet` at each login.
