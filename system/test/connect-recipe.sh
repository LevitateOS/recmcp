#!/usr/bin/env bash
# Proves that an agent program installed with the real Recipe is connected by
# itself, with the same container as connect.sh.
#
#   RECIPE=path/of/recipe RECIPES=path/of/recipes system/test/connect-recipe.sh [recmcp program]
#
# `recipe` is a build of tools/recipe, `recipes` the folder of recipes (both from
# a checkout of LevitateOS; they are only read). Recipe runs as `alice` after
# login: codex, claude-code and opencode are installed with `recipe install`,
# and nothing else is typed. Recipe cannot run as root in a rootless Podman
# container (it has no ids for the recipe's identity), so "for everyone" is the
# computer's store /var/lib/recipe, made over to alice, which is what
# `recipe install --package-root /var/lib/recipe` writes for root. It needs the
# network and takes about 15 minutes, nearly all of it Recipe's downloads.
set -u

here=$(cd "$(dirname "$0")/../.." && pwd)
recmcp=${1:-${CARGO_TARGET_DIR:-$here/../../../mcp-connect-target}/x86_64-unknown-linux-musl/debug/recmcp}
: "${RECIPE:?set RECIPE to a built recipe program}" "${RECIPES:?set RECIPES to the recipes folder}"
box=recmcp-connect-recipe
failed=0

say() { printf '\n== %s\n' "$*"; }
pass() { printf 'ok    %s\n' "$*"; }
fail() { printf 'FAIL  %s\n' "$*"; failed=$((failed + 1)); }
check() { local what=$1; shift; if "$@" >/dev/null 2>&1; then pass "$what"; else fail "$what"; fi; }
as() {
    local user=$1; shift; local uid
    uid=$(podman exec "$box" id -u "$user")
    podman exec -i -u "$user" -w "/home/$user" -e "HOME=/home/$user" -e "XDG_RUNTIME_DIR=/run/user/$uid" \
        -e "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$uid/bus" -e RECIPE_PATH=/opt/recipes \
        -e "PATH=/home/$user/.local/share/recipe/profile/bin:/var/lib/recipe/profile/bin:/usr/local/bin:/usr/bin" "$box" "$@"
}
strip() { sed 's/\x1b\[[0-9;?]*[a-zA-Z]//g'; }

# Install with Recipe as alice, then say how long it took until `grep` finds the
# entry in her settings: the clock runs inside the container, from the end of
# `recipe install`.
install_and_time() { # install_and_time NAME "recipe args" "file glob" "text"
    as alice bash -c "recipe install $2 </dev/null >/tmp/install-$1.log 2>&1; rc=\$?
        t0=\$(date +%s%N); n=0
        until cat $3 2>/dev/null | grep -q $4 || [ \$n -ge 400 ]; do sleep 0.02; n=\$((n+1)); done
        echo \"recipe rc=\$rc, entry \$(( (\$(date +%s%N) - t0) / 1000000 )) ms after recipe returned\"
        [ \$n -lt 400 ]"
}

say "container"
podman rm -f "$box" >/dev/null 2>&1
podman build -q -t recmcp-connect-test -f "$here/system/test/Containerfile" "$here/system/test" >/dev/null 2>&1 || exit 2
podman run -d --name "$box" --systemd=always --hostname levitate recmcp-connect-test >/dev/null || exit 2
for _ in $(seq 40); do
    case $(podman exec "$box" systemctl is-system-running 2>/dev/null) in running | degraded) break ;; esac
    sleep 1
done
podman cp "$recmcp" "$box:/tmp/recmcp"; podman exec "$box" install -m 755 /tmp/recmcp /usr/bin/recmcp
podman cp "$RECIPE" "$box:/tmp/recipe"; podman exec "$box" install -m 755 /tmp/recipe /usr/bin/recipe
podman cp "$RECIPES" "$box:/opt/recipes"
podman cp "$here/system/usr/." "$box:/usr/"
podman exec "$box" mkdir -p /etc/codex
podman exec -i "$box" sh -c 'sed s/@SYSTEM@/levitate/ > /etc/codex/config.toml' < "$here/system/etc/codex/config.toml.in"
podman exec "$box" sh -c 'mv /etc/os-release /etc/os-release.fedora; printf "ID=levitateos\n" > /etc/os-release; chmod -R a+rX /usr/lib/systemd/user /opt/recipes /etc/codex'
podman exec "$box" systemctl start user@1000.service user@1001.service
sleep 3
check "the path unit waits (alice, bob)" sh -c "[ \"\$(podman exec -u alice -e XDG_RUNTIME_DIR=/run/user/1000 $box systemctl --user is-active recmcp-connect.path)\" = active ]"

say "for everyone: claude-code in the computer's store, which both accounts have on their PATH"
podman exec "$box" sh -c 'mkdir -p /var/lib/recipe && chown alice /var/lib/recipe'
as alice recipe install claude-code --package-root /var/lib/recipe </dev/null >/tmp/everyone.log 2>&1
for u in alice bob; do
    for _ in $(seq 40); do as $u recmcp connect --list | grep -q '^claude: connected' && break; sleep 0.25; done
    check "$u: claude connected from /var/lib/recipe" sh -c "podman exec -u $u -e HOME=/home/$u -e PATH=/usr/bin $box recmcp connect --list | grep -q '^claude: connected'"
done
out=$(as bob timeout 120 claude mcp list </dev/null 2>&1 | strip)
check "bob: claude mcp list shows levitate connected" grep -q 'levitate.*Connected' <<<"$out"

say "for me: codex and opencode, with the real recipe command, as alice after login"
install_and_time codex codex "/home/alice/.codex/config.toml /etc/codex/config.toml" levitate
check "codex: connected" sh -c "podman exec -u alice -e HOME=/home/alice -e PATH=/home/alice/.local/share/recipe/profile/bin:/usr/bin $box codex mcp list | grep -q '^levitate .*enabled'"
install_and_time opencode opencode "/home/alice/.config/opencode/opencode.json*" levitate
for _ in $(seq 20); do
    out=$(as alice timeout 120 opencode mcp list </dev/null 2>&1 | strip)
    grep -q 'levitate.*connected' <<<"$out" && break
    sleep 3
done
echo "$out" | sed 's/^/      /'
check "opencode mcp list: levitate connected" grep -q 'levitate.*connected' <<<"$out"
as alice journalctl --user -u recmcp-connect.service --no-pager | grep -E "Starting|connected as" | tail -6 | sed 's/^/      /'

say "claude-code for me too, then: no settings file is not a removal"
install_and_time claude-code "claude-code" "/home/alice/.claude.json" levitate || true
as alice sh -c 'mv ~/.claude.json /tmp/claude.json.gone'
as alice recmcp connect claude
check "claude: the file was gone, so it is connected again" sh -c "podman exec -u alice $box grep -q levitate /home/alice/.claude.json"
as alice claude mcp remove --scope user levitate </dev/null >/dev/null 2>&1
as alice recmcp connect claude
check "claude: removed from a file that is still there, it stays out" sh -c "! podman exec -u alice $box grep -q '\"levitate\"' /home/alice/.claude.json"
as alice recmcp connect --remove claude >/dev/null
as alice sh -c 'mv ~/.claude.json /tmp/claude.json.gone2'
as alice recmcp connect claude
check "claude: --remove stays out even when the file is gone" sh -c "! podman exec -u alice $box test -e /home/alice/.claude.json"

say "result"
if [ "$failed" -eq 0 ]; then echo "all passed"; else echo "$failed failed"; fi
[ -n "${KEEP:-}" ] || podman rm -f "$box" >/dev/null 2>&1
exit "$failed"
