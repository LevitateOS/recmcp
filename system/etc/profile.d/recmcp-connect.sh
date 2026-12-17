# For a system without systemd user units (AcornOS, OpenRC): connect this
# system's MCP server to the agent programs of an ordinary account at login.
# Silent, in the background, and harmless when it fails.
[ "$(id -u)" -ne 0 ] && command -v recmcp >/dev/null 2>&1 &&
    (recmcp connect --quiet >/dev/null 2>&1 &)
