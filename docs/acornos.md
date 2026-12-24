# recmcp on AcornOS: OpenRC and doas

Design, 2026-12-24. Waits for the owner. No code is written.

The tools, the levels (`prepare`, `change`, `none`), the 8 hours and the helper's
fixed list of operations (`TABLE` in `src/helper.rs`) stay as they are. What
changes is what stands under them. recmcp finds out when it runs whether systemd
or OpenRC runs the computer and whether it has sudo or doas; it stays one
program for all systems.

"Tried" below means: with AcornOS's own `doas` program in a small test root, not
on an installed AcornOS. Everything else comes from reading code.

## 1. Permission: `doas recmcp allow change`

- The grant file is the same. The rule goes to `/etc/doas.d/recmcp-UID.conf`:
  `permit nopass NAME as root cmd /usr/bin/recmcp args root-helper`.
- Tried: this rule wins over the password rule in `/etc/doas.conf`; other
  arguments, no arguments and another account are refused; the caller cannot
  change `DOAS_USER`, from which the helper learns who asks.
- Tried: one faulty file in `/etc/doas.d` stops doas for everybody. So the rule is
  checked with `doas -C` under a name doas does not read, and renamed after that.

## 2. Root's helper without systemd

On systemd each change runs in a unit, out of the caller's reach. OpenRC has no
such thing. Tried: through doas the caller's limits on files, the umask and
ignored signals reach the helper, so a caller could break a change halfway.

So the helper first makes itself independent, before it reads the request:

- a process and session of its own, with no terminal, open files or variables of
  the caller;
- limits, priority, signals and umask set to those of the system's first
  process, and its own control group where there are any;
- it compares the result with the first process, and changes nothing where
  something still differs.

No service of root's runs all the time for this, and nothing listens. After that
the way is the same as now: grant, one lock, checks, grant again, change.

## 3. Services

- **Listing** reads OpenRC's own state: started, stopped, failed, crashed, and
  the runlevel a service starts in. No script is run for it.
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

## 4. The log

- `logs` reads `/var/log/messages` and the older files beside it: by service,
  time, importance and text. Both roots share them. The lines carry no year; it
  follows from the order of the lines.
- Only administrators (group `wheel`) may read it. Another account is told so. The
  way to give access would be to make it an administrator, so recmcp does not
  suggest that.
- Today the log keeps about 400 KB and leaves out what the kernel says. The image
  gets a larger one (5 older files of 10 MB) and starts `klogd`.
- Any account can write lines into this log, also false ones. So the record of
  grants, changes and refusals also goes to `/var/log/recmcp.log`, which only
  root writes.

## 5. The alerts

Neither is taken from the log, because anybody could make one up there.

- **`service_failed`** comes from OpenRC's state in `/run/openrc`: a service that
  did not start (seen at once), or one whose program is gone (looked at once a
  minute). `result` is `start-failed` or `crashed`.
- **`root_fell_back`** has no source today. recab writes this message to the
  kernel's buffer, which is empty after the restart. recab gets one small file in
  `/var/lib/recab/`, written before it restarts or goes back: which root, which one
  it goes back to, how and when. `system` reads the same file.
- As on the other systems, an alert reaches an agent whose chat is open. Starting
  an agent by itself needs recagent, which AcornOS does not have. That is not part
  of this.

## 6. Words

One function makes every command that a person is told to type, so AcornOS says
`doas`, `rc-service` and `rc-update`, and the others `sudo` and `systemctl`. The
skills get the same treatment when they are read out. Then `docs/full-systems.md`,
`README.md`, `docs/gaps.md`, and the AcornOS release text and website.

## 7. Where the work is

| Repository | What |
| --- | --- |
| recmcp | Sections 1 to 6 |
| recab | The file for `root_fell_back`, and its line in `REQUIREMENTS.md` |
| builder | The log's size, `klogd`, `/etc/doas.d` |
| install-tests | The four recmcp scenarios also for AcornOS |

The log and `klogd` are files of the system. So this reaches people with a new
AcornOS release, and not as an update of recmcp alone.

## 8. Proof

On an installed AcornOS with two roots, in a VM:

1. list services; start, stop, restart, enable and disable one; the same after a
   restart of the computer;
2. read the log by service, time and text;
3. `allow prepare`, `change`, `none`, a grant that ended, another account, changed
   arguments, tight limits from the caller, a closed terminal during a change, each
   kept service, and a service written by hand;
4. a service that fails and one that crashes; a bad root that falls back.

Then once with one root: `allow prepare` is refused, and `change` works.
