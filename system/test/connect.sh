#!/usr/bin/env bash
# Proves that agent programs connect to recmcp by themselves, in a Podman
# container that starts systemd as its first process, with an ordinary account.
#
#   system/test/connect.sh [path of the recmcp program, built with --features system]
#
# The container is a Fedora image with the files of system/ put where the image
# of a LevitateOS puts them (see system/README.md). Each agent program is then
# installed, while the account's user manager is running, as its maker says;
# nothing but that is typed. No login, no key, no model: only the programs' own
# list commands. It downloads about 700 MB the first time (set DL to keep the
# tarballs between runs) and takes about 8 minutes.
set -u

here=$(cd "$(dirname "$0")/../.." && pwd)
recmcp=${1:-${CARGO_TARGET_DIR:-/dev/shm/mcp-connect-target}/debug/recmcp}
[ -x "$recmcp" ] || { echo "no recmcp program at $recmcp" >&2; exit 2; }
image=recmcp-connect-test
box=recmcp-connect-test
failed=0

say() { printf '\n== %s\n' "$*"; }
pass() { printf 'ok    %s\n' "$*"; }
fail() { printf 'FAIL  %s\n' "$*"; failed=$((failed + 1)); }
check() { # check "what" command...
    local what=$1; shift
    if "$@" >/dev/null 2>&1; then pass "$what"; else fail "$what"; fi
}

# As root, or as alice with her user manager's environment.
root() { podman exec -i "$box" "$@"; }
alice() {
    podman exec -i -u alice -e HOME=/home/alice -e XDG_RUNTIME_DIR=/run/user/1000 \
        -e DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus -w /home/alice \
        -e PATH=/home/alice/.local/bin:/home/alice/.opencode/bin:/usr/local/bin:/usr/bin:/usr/sbin \
        "$box" "$@"
}
strip() { sed 's/\x1b\[[0-9;?]*[a-zA-Z]//g'; }

say "container"
podman rm -f "$box" >/dev/null 2>&1
podman build -q -t "$image" -f "$here/system/test/Containerfile" "$here/system/test" >/dev/null 2>&1 || exit 2
podman run -d --name "$box" --systemd=always --hostname levitate "$image" >/dev/null || exit 2
for _ in $(seq 40); do
    state=$(root systemctl is-system-running 2>/dev/null)
    case $state in running|degraded) break ;; esac
    sleep 1
done
echo "systemd: $state"

say "the image's files (system/README.md)"
podman cp "$recmcp" "$box:/tmp/recmcp"
root install -m 755 /tmp/recmcp /usr/bin/recmcp
podman cp "$here/system/usr/." "$box:/usr/"
podman cp "$here/system/etc/profile.d/recmcp-connect.sh" "$box:/etc/profile.d/recmcp-connect.sh"
root mkdir -p /etc/codex
root sh -c 'sed s/@SYSTEM@/levitate/ > /etc/codex/config.toml' < "$here/system/etc/codex/config.toml.in"
root sh -c 'mv /etc/os-release /etc/os-release.fedora; printf "ID=levitateos\nNAME=LevitateOS\n" > /etc/os-release'
root chmod -R a+rX /usr/lib/systemd/user /etc/codex

say "alice logs in: her user manager starts, and the units with it"
root systemctl start user@1000.service
for _ in $(seq 30); do alice systemctl --user is-active default.target >/dev/null 2>&1 && break; sleep 1; done
check "the path unit waits for programs" test "$(alice systemctl --user is-active recmcp-connect.path)" = active
alice recmcp connect --list | sed 's/^/      /'
check "nothing is installed yet" sh -c "podman exec -u alice -e HOME=/home/alice $box recmcp connect --list | grep -vc 'not installed' | grep -qx 0"

say "a burst of changes does not stop the units (systemd's start limit)"
starts() { alice journalctl --user -u recmcp-connect.service --no-pager | grep -c 'Starting recmcp-connect'; }
# CPU time of everything in alice's slice (the units are all there is that runs).
cpu_ms() { root sh -c 'sed -n "s/^usage_usec //p" /sys/fs/cgroup/user.slice/user-1000.slice/cpu.stat' | awk '{ printf "%d", $1 / 1000 }'; }
before=$(starts); cpu0=$(cpu_ms)
alice bash -c 'mkdir -p ~/.local/share/recipe; for i in $(seq 12); do mkdir -p ~/.local/share/recipe/g$i; ln -sfn g$i ~/.local/share/recipe/profile; sleep 0.4; done'
echo "      12 replacements of Recipe's link in 5 seconds"
sleep 2
check "the path unit still waits" test "$(alice systemctl --user is-active recmcp-connect.path)" = active
root bash -c 'mkdir -p /usr/bin/burst; for i in $(seq 2000); do echo x > /usr/bin/burst/f$i; done; for i in $(seq 2000); do : > /usr/bin/f$i; done'
sleep 3
check "the path unit still waits after 2,000 files in /usr/bin" test "$(alice systemctl --user is-active recmcp-connect.path)" = active
echo "      the service started $(( $(starts) - before )) times and used $(( $(cpu_ms) - cpu0 )) ms of CPU for both bursts"
root bash -c 'for i in $(seq 2000); do rm -f /usr/bin/f$i; done; rm -rf /usr/bin/burst'

# Waits until `recmcp connect --list` says connected for a program.
connected() {
    for _ in $(seq 60); do
        alice recmcp connect --list 2>/dev/null | grep -q "^$1: connected" && return 0
        sleep 1
    done
    return 1
}

say "install each agent program as its maker says, in the same session"
dl=${DL:-}
fetch() { # fetch URL FILE
    if [ -n "$dl" ] && [ -s "$dl/$2" ]; then podman cp "$dl/$2" "$box:/tmp/$2"; return; fi
    alice curl -fsSL -o "/tmp/$2" "$1" 2>/dev/null || root curl -fsSL -o "/tmp/$2" "$1"
    if [ -n "$dl" ]; then mkdir -p "$dl"; podman cp "$box:/tmp/$2" "$dl/$2"; fi
}
start=$(date +%s)

# Codex: the maker's release file, put in /usr/local/bin as Recipe does. Its entry is the system's file.
fetch https://github.com/openai/codex/releases/latest/download/codex-x86_64-unknown-linux-musl.tar.gz codex.tgz
root sh -c 'mkdir -p /tmp/codex && tar xzf /tmp/codex.tgz -C /tmp/codex && install -m 755 /tmp/codex/codex-* /usr/local/bin/codex'
check "codex: connected by itself" connected codex

# OpenCode: the maker's installer, as the account.
alice sh -c 'curl -fsSL https://opencode.ai/install | bash' >/dev/null 2>&1
check "opencode 1: installed" alice opencode --version
alice sh -c 'opencode upgrade --major' >/dev/null 2>&1 </dev/null
echo "opencode: $(alice opencode --version </dev/null 2>&1 | strip | tail -1)"
check "opencode: connected by itself" connected opencode

# Claude Code: the maker's installer, as the account.
alice sh -c 'curl -fsSL https://claude.ai/install.sh | bash' >/dev/null 2>&1
check "claude: connected by itself" connected claude

# pi: the maker's release file.
fetch https://github.com/earendil-works/pi/releases/latest/download/pi-linux-x64.tar.gz pi.tgz
root sh -c 'tar xzf /tmp/pi.tgz -C /usr/local/lib && ln -sf /usr/local/lib/pi/pi /usr/local/bin/pi'
check "pi: connected by itself" connected pi

# Muse: the maker's launcher, which fetches the program.
alice sh -c 'mkdir -p ~/.local/bin && curl -fsSL https://api.meta.ai/muse-launcher.sh -o ~/.local/bin/muse && chmod +x ~/.local/bin/muse && MUSE_LAUNCHER_INSTALL=1 ~/.local/bin/muse' >/dev/null 2>&1 </dev/null
check "muse: connected by itself" connected muse
echo "all five took $(( $(date +%s) - start )) seconds, installs included"

say "each program's own list command shows the server"
export PI_SKIP_VERSION_CHECK=1
out=$(alice timeout 120 claude mcp list </dev/null 2>&1 | strip)
echo "$out" | sed 's/^/      /'
check "claude mcp list: levitate connected" grep -q 'levitate: .*Connected' <<<"$out"
out=$(alice codex mcp list </dev/null 2>&1 | strip)
echo "$out" | sed 's/^/      /'
check "codex mcp list: levitate enabled" grep -Eq '^levitate .*enabled' <<<"$out"
# The installer gave OpenCode 1 and the upgrade OpenCode 2: connect moves its entry to where 2 reads it.
for _ in $(seq 20); do
    out=$(alice timeout 120 opencode mcp list </dev/null 2>&1 | strip)
    grep -q 'levitate.*connected' <<<"$out" && break
    sleep 3
done
echo "$out" | sed 's/^/      /'
check "opencode mcp list: levitate connected" grep -q 'levitate.*connected' <<<"$out"
out=$(alice env PI_SKIP_VERSION_CHECK=1 timeout 120 pi mcp list </dev/null 2>&1 | strip)
echo "$out" | sed 's/^/      /'
check "pi mcp list: levitate connected, tools direct" grep -Eq 'levitate: connected.*direct' <<<"$out"
out=$(alice muse mcp list --user --json </dev/null 2>&1)
check "muse mcp list: levitate enabled and optional" sh -c "echo '$out' | grep -q '\"name\":\"levitate\"' && echo '$out' | grep -q '\"required\":false'"

say "the unit did it, not a person"
alice journalctl --user -u recmcp-connect.service --no-pager 2>/dev/null | tail -5 | sed 's/^/      /'
check "the service ran by itself" alice sh -c 'journalctl --user -u recmcp-connect.service --no-pager | grep -q "Finished"'
check "the service is idle again" test "$(alice systemctl --user is-active recmcp-connect.service)" != active

say "their own servers still work, beside ours"
alice claude mcp add --scope user mine -- /bin/true >/dev/null 2>&1
alice codex mcp add mine -- /bin/true >/dev/null 2>&1
alice sh -c 'PI_SKIP_VERSION_CHECK=1 pi mcp add mine -- /bin/true' >/dev/null 2>&1
alice muse mcp add mine --user -- /bin/true >/dev/null 2>&1
alice opencode mcp add mine --global -- /bin/true >/dev/null 2>&1 </dev/null
check "claude has both" sh -c "podman exec -u alice -e HOME=/home/alice $box timeout 120 /home/alice/.local/bin/claude mcp list 2>&1 | grep -q '^mine' && podman exec -u alice -e HOME=/home/alice $box timeout 120 /home/alice/.local/bin/claude mcp list 2>&1 | grep -q '^levitate'"
check "codex has both" sh -c "podman exec -u alice -e HOME=/home/alice $box codex mcp list 2>&1 | grep -c -E '^(mine|levitate) ' | grep -qx 2"
check "pi has both" sh -c "podman exec -u alice -e HOME=/home/alice -e PI_SKIP_VERSION_CHECK=1 $box timeout 120 pi mcp list 2>&1 | grep -c -E '^(mine|levitate):' | grep -qx 2"
check "muse has both" sh -c "podman exec -u alice -e HOME=/home/alice $box /home/alice/.local/bin/muse mcp list --user --json 2>&1 | grep -o '\"name\":\"[a-z]*\"' | sort | tr '\n' ' ' | grep -q 'levitate.*mine'"
out=$(alice sh -c 'sleep 8; timeout 120 opencode mcp list' </dev/null 2>&1 | strip)
check "opencode has both" sh -c "echo '$out' | grep -q 'levitate' && echo '$out' | grep -q 'mine'"

say "switched off stays off"
alice sh -c 'printf "\n[mcp_servers.levitate]\nenabled = false\n" >> ~/.codex/config.toml'
alice recmcp connect
alice recmcp connect --list | sed 's/^/      /'
check "codex: reported as switched off" sh -c "podman exec -u alice -e HOME=/home/alice $box recmcp connect --list | grep -q '^codex: switched off'"
check "codex: its list says disabled" sh -c "podman exec -u alice -e HOME=/home/alice $box codex mcp list | grep -q '^levitate .*disabled'"

say "removed stays removed (by the person, and with --remove)"
alice claude mcp remove --scope user levitate >/dev/null 2>&1
alice sh -c 'PI_SKIP_VERSION_CHECK=1 pi mcp remove levitate' >/dev/null 2>&1
alice recmcp connect
# Something appears in a watched folder: the unit runs, and still puts nothing back.
alice sh -c 'touch ~/.local/bin/just-a-file'
sleep 8
check "claude: stays out" sh -c "! podman exec -u alice -e HOME=/home/alice $box grep -q '\"levitate\"' /home/alice/.claude.json"
check "pi: stays out" sh -c "! podman exec -u alice $box grep -q levitate /home/alice/.pi/agent/mcp.json"
alice recmcp connect --remove muse
alice recmcp connect
check "muse: --remove took it out and it stays out" sh -c "! podman exec -u alice -e HOME=/home/alice $box /home/alice/.local/bin/muse mcp list --user --json | grep -q '\"name\":\"levitate\"'"
alice recmcp connect --list | sed 's/^/      /'
alice recmcp connect --again claude >/dev/null
check "claude: --again puts it back" sh -c "podman exec -u alice -e HOME=/home/alice $box grep -q '\"levitate\"' /home/alice/.claude.json"
check "claude: its own server is untouched" sh -c "podman exec -u alice -e HOME=/home/alice $box grep -q '\"mine\"' /home/alice/.claude.json"

say "a broken settings file is left alone"
alice sh -c 'printf "{ \"mcpServers\": { broken" > ~/.config/muse/settings.json; printf "// c\n{ \"mcp\": ]" > ~/.config/opencode/opencode.jsonc 2>/dev/null; sum=$(sha256sum ~/.config/muse/settings.json ~/.config/opencode/opencode.jsonc | sha256sum); echo "$sum" > /tmp/sums'
alice recmcp connect --again muse opencode 2>&1 | sed 's/^/      /'
alice sh -c 'test "$(sha256sum ~/.config/muse/settings.json ~/.config/opencode/opencode.jsonc | sha256sum)" = "$(cat /tmp/sums)"' && pass "both files are as they were" || fail "a broken file changed"
check "and it says so, with exit 1" sh -c "! podman exec -u alice -e HOME=/home/alice $box recmcp connect muse"

say "never as root"
check "root is refused" sh -c "! podman exec $box recmcp connect"

say "result"
if [ "$failed" -eq 0 ]; then echo "all passed"; else echo "$failed failed"; fi
[ -n "${KEEP:-}" ] || podman rm -f "$box" >/dev/null 2>&1
exit "$failed"
