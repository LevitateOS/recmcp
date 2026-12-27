# What goes into the image

The files here are for the image of a full system (LevitateOS, EmberOS, and
AcornOS in its own way, below). Paths are as in the image; permissions are the
usual ones (files 0644, no one needs to write them).

| File here | Where it goes | Notes |
| --- | --- | --- |
| `usr/lib/systemd/user/recmcp-connect.service` | `/usr/lib/systemd/user/recmcp-connect.service` | runs `/usr/bin/recmcp connect --quiet`, one shot |
| `usr/lib/systemd/user/recmcp-connect.path` | `/usr/lib/systemd/user/recmcp-connect.path` | watches the folders where agent programs appear |
| `usr/lib/systemd/user/default.target.wants/recmcp-connect.service` and `.path` | `/usr/lib/systemd/user/default.target.wants/` | the two symbolic links that enable both for every account (or `systemctl --global enable recmcp-connect.path recmcp-connect.service`) |
| `etc/codex/config.toml.in` | `/etc/codex/config.toml` | replace `@SYSTEM@` by `levitate`, `ember` or `acorn` |
| `etc/profile.d/recmcp-connect.sh` | `/etc/profile.d/recmcp-connect.sh` | only where there are no user units (AcornOS) |
| `test/connect.sh`, `test/connect-recipe.sh`, `test/Containerfile` | not in the image | the proofs, see below |

`/usr/bin/recmcp` (built with `--features system`) and `sleep` in `/usr/bin`
are the other things the units need. The server's name in the people's settings
comes from `ID` in `/etc/os-release` (`levitateos`, `emberos`, `acornos`), and
the host name where that is another one. Codex's file must carry the same name.

The user manager of systemd runs while the account is logged in, so the units
run at the first login and after every install in that session. An account
that has no user manager (a text login without `pam_systemd`) is covered at the
next login by nothing but `recmcp connect` typed once.

## AcornOS (OpenRC, no user units of systemd)

Install `etc/profile.d/recmcp-connect.sh` and `/etc/codex/config.toml`, and
leave the units out. Every login shell then runs `recmcp connect --quiet` in the
background, which covers a program installed before the login. A program that
Recipe installs or updates for the account in the same session is connected
within moments: without systemd, Recipe starts `recmcp connect --quiet` in the
background as that account. One installed in another way is connected at the
next login shell. To connect those in the same session too, `inotifywait` on the
four folders from a login script would be needed, and it was left out for the
cost of a process that waits all day.

## The proof

`test/connect.sh [recmcp program]` builds a Fedora image with systemd as its
first process, puts these files where the image does, logs in `alice`, installs
all five agent programs as their makers say (the installers of claude.ai and
opencode.ai, the release files of Codex and pi, Meta's launcher for Muse), and
checks each program's own list command, own servers beside ours, switched off
and removed staying so, and a broken file left alone. It needs Podman and the
network, a recmcp built with `--features system`, and takes about 4 minutes with
the downloads kept (`DL=folder`), 6 without; `KEEP=1` leaves the container.

`test/connect-recipe.sh` does the same with the real Recipe: `RECIPE=... RECIPES=...
test/connect-recipe.sh` installs claude-code, codex and opencode with `recipe
install` as `alice` after login (and claude-code into `/var/lib/recipe` for
everyone), and times the entry from the end of `recipe install`. Recipe cannot
run as root in a rootless container, so the store for everyone is `/var/lib/recipe`
made over to alice. It takes about 15 minutes, nearly all Recipe's downloads.

Recipe's `profile` is a link that each change replaces in one step, so the path
unit watches the folder that holds it (`~/.local/share/recipe`, `/var/lib/recipe`,
`/usr/lib/recipe`), and `connect` goes over the programs again when those
folders changed while it ran, because systemd does not start a unit again for a
change that comes while it runs. There is no fixed wait.
