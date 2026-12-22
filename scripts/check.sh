#!/bin/sh
# The quick checks of recmcp, in one command, for both builds (the container's
# and the full system's): clippy and the skills against the program.
# Skips the lines about `recipe`, `recab` and `recagent` where those are not
# installed ($RECIPE_BIN, $RECAB_BIN, $RECUPDATE_BIN and $RECAGENT_BIN name them).
set -eu
cd "$(dirname "$0")/.."
for features in "" "--features system"; do
    # shellcheck disable=SC2086
    cargo clippy --all-targets $features -- -D warnings
    # shellcheck disable=SC2086
    cargo build $features
    scripts/check-skills.py
done
