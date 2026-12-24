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
- This rule wins over the password rule in `/etc/doas.conf`. Other arguments, no
  arguments and another account are refused. The caller cannot change
  `DOAS_USER`, from which the helper learns who asks.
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
the way is the same: grant, one lock, checks, grant again, change. A change that
takes longer than a minute goes on and is not cut off.

## Services

- **Listing** reads OpenRC's own files (`src/openrc.rs`): the state, and the
  runlevel a service starts in. No script is run for it. Services are shown by
  their OpenRC names. The state `failed` comes with `crashed` or `start-failed`.
  With one root, a service that starts with the computer and does not run shows
  as `stopped-or-failed`, because nothing records which.
- **Changing** uses `rc-service NAME start|stop|restart` and
  `rc-update add|del NAME default`. `sshd` and `sshd.service` both work as a name.
- **Kept for the person:** everything in the runlevels `sysinit`, `boot` and
  `shutdown`, and `syslog`, `klogd`, `dbus`, `elogind`, `polkit`, `auditd`,
  `crond`, `local`, `udev*`, `user*` and `rec*`. The firewall may be started and
  not stopped. Services that start or stop along with one are checked too.
- **Stricter than on systemd:** an OpenRC service is a shell script, and nobody
  can tell for certain what a script will run. So the helper takes only services
  that came with AcornOS, unchanged, or with software installed for everyone. It
  refuses one that names a file a person can write. A service somebody wrote by
  hand stays with the person: `doas rc-service NAME start`.
  With one root there is no shipped copy to compare with. There, a service of the
  base must be root's alone and name no such file.

## The log

- `logs` reads `/var/log/messages` and the older files beside it: by service,
  time, importance and text. Both roots share them. The lines carry no year; it
  follows from the order of the lines.
- The image keeps 5 older files of 10 MB and runs `klogd`, so that what the
  kernel says is there too.
- Only the group `wheel`, the administrators, may read it. Another account is
  told so. The way to give access would be to make it an administrator, so recmcp
  does not suggest that.
- Any account can write lines into this log, also false ones. So recmcp's own
  record of grants, changes and refusals is in `/var/log/recmcp.log`, which only
  root writes.

## The alerts

Neither is taken from the log, because anybody could make one up there.

- **`service_failed`** comes from OpenRC's state in `/run/openrc`: at once for a
  service that did not start, and within a minute for one whose program is gone.
  `result` is `start-failed` or `crashed`.
- **`root_fell_back`** comes from recab's file `/var/lib/recab/fell-back.json`,
  written before recab restarts or goes back: which root, which one it goes back
  to, how and when. The kernel's buffer, where recab also says it, is empty after
  the restart. `system` reads the same file. A root that fails before recab runs,
  in the initramfs, leaves no such file.

As on the other systems, an alert reaches an agent whose chat is open. Starting
an agent by itself needs recagent, which AcornOS does not have.

## Connecting an agent program

AcornOS has no user units, so a script in `/etc/profile.d` runs
`recmcp connect --quiet` at each login.
