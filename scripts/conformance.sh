#!/bin/sh
# The official MCP conformance tests (github.com/modelcontextprotocol/conformance,
# at the pinned version) against recmcp, through a bridge that exists for the
# tests only (tests/conformance/bridge.py, 127.0.0.1, throwaway HOME).
#
#     scripts/conformance.sh [RECMCP [SPEC-VERSION...]]
#
# Needs node and npm. Without a version it runs 2026-07-28 and 2025-11-25.
# Failures that are expected are in tests/conformance/expected-failures.yml,
# each with its reason; any other failure makes this exit 1.
set -eu
VERSION=0.2.0
cd "$(dirname "$0")/.."
binary=${1:-$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug/recmcp}
[ $# -gt 0 ] && shift
[ $# -gt 0 ] || set -- 2026-07-28 2025-11-25
work=$(mktemp -d)
trap 'kill "$bridge" 2>/dev/null || true; rm -rf "$work"' EXIT
python3 tests/conformance/bridge.py "$binary" >"$work/url" &
bridge=$!
while ! [ -s "$work/url" ]; do sleep 0.2; done
url=$(cat "$work/url")
# The extensions are off the timeline of the specification, so a run at a
# version leaves them out; each is named, and run at 2026-07-28, where they live.
# The ui and events extensions have no scenarios in this version of the tests.
extensions="sep-2640-skills-directory sep-2640-skills-enumeration sep-2640-skills-manifest
    tasks-lifecycle tasks-capability-negotiation tasks-wire-fields tasks-request-state-removal
    tasks-mrtr-input tasks-request-headers tasks-dispatch-and-envelope tasks-status-notifications
    tasks-required-task-error tasks-mrtr-composition"
expected="$PWD/tests/conformance/expected-failures.yml"
conformance() {
    (cd "$work" && npx --yes "@modelcontextprotocol/conformance@$VERSION" server --url "$url" \
        --expected-failures "$expected" "$@")
}
status=0
for version in "$@"; do
    echo "== spec $version"
    conformance --spec-version "$version" || status=1
done
for scenario in $extensions; do
    echo "== extension $scenario"
    conformance --scenario "$scenario" --spec-version 2026-07-28 --force || status=1
done
exit $status
