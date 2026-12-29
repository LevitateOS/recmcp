const RECIPE_API = 1;
// recmcp on a full system (built with its `system` feature). Codex's settings name the
// system, so the archive holds them once per system, as codex/NAME/config.toml:
// whoever fills in this recipe puts the system's name (levitate, ember or bloodloss)
// for @SYSTEM@ in FILES. The OpenRC archive is AcornOS's alone.
//
// PACKAGE.version and the url and sha256 of SOURCES are filled in by whoever makes a
// system or publishes an update. Recipe starts nothing to install this.
const NEEDS = #{
    outputs: #{ system: "directory" },
    network: ["github.com:443", "release-assets.githubusercontent.com:443", "objects.githubusercontent.com:443"],
    network_max_bytes: 33554432,
};

const ABOUT = #{
    kind: "system",
    part_of_system: true,
    category: "utilities",
    libc: ["glibc", "musl"],
    details: "recmcp lets your AI agent see and look after this computer, with your yes for every change.",
    homepage: "https://github.com/LevitateOS/recmcp",
    license: "MIT OR Apache-2.0",
};

const PACKAGE = #{ name: "recmcp", version: "0.0.0", description: "This system, for your AI agent" };

const SOURCES = #{
    glibc: #{
        url: "https://github.com/LevitateOS/prebuilt/releases/download/unfilled/recmcp-systemd.tar.gz",
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        strip: false,
        libc: "glibc",
    },
    musl: #{
        url: "https://github.com/LevitateOS/prebuilt/releases/download/unfilled/recmcp-openrc.tar.gz",
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
        strip: false,
        libc: "musl",
    },
};

const FILES = [
    ["glibc/usr/bin/recmcp", "usr/bin/recmcp", 0o755],
    ["glibc/codex/@SYSTEM@/config.toml", "etc/codex/config.toml", 0o644],
    ["glibc/usr/lib/systemd/user/recmcp-connect.path", "usr/lib/systemd/user/recmcp-connect.path", 0o644],
    ["glibc/usr/lib/systemd/user/recmcp-connect.service", "usr/lib/systemd/user/recmcp-connect.service", 0o644],
    ["glibc/usr/lib/systemd/user/default.target.wants/", "usr/lib/systemd/user/default.target.wants/"],
    ["glibc/usr/share/licenses/recmcp/LICENSE-MIT", "usr/share/licenses/recmcp/LICENSE-MIT", 0o644],
    ["glibc/usr/share/licenses/recmcp/LICENSE-APACHE", "usr/share/licenses/recmcp/LICENSE-APACHE", 0o644],
    ["glibc/usr/share/licenses/recmcp/THIRD-PARTY-LICENSES.txt", "usr/share/licenses/recmcp/THIRD-PARTY-LICENSES.txt", 0o644],
    ["musl/usr/bin/recmcp", "usr/bin/recmcp", 0o755],
    ["musl/codex/acorn/config.toml", "etc/codex/config.toml", 0o644],
    ["musl/etc/profile.d/recmcp-connect.sh", "etc/profile.d/recmcp-connect.sh", 0o644],
    ["musl/etc/bash/recmcp-connect.sh", "etc/bash/recmcp-connect.sh", 0o644],
    ["musl/usr/share/licenses/recmcp/LICENSE-MIT", "usr/share/licenses/recmcp/LICENSE-MIT", 0o644],
    ["musl/usr/share/licenses/recmcp/LICENSE-APACHE", "usr/share/licenses/recmcp/LICENSE-APACHE", 0o644],
    ["musl/usr/share/licenses/recmcp/THIRD-PARTY-LICENSES.txt", "usr/share/licenses/recmcp/THIRD-PARTY-LICENSES.txt", 0o644],
];
