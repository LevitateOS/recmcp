---
name: write-a-recipe
description: Write a Recipe recipe for a program that has none, check it, and install it for the person. Use when find_recipes has nothing for a program the person wants.
---

# Write a recipe for a program that has none

A recipe is a Rhai file of plain declarations: where the program comes from, its checksum, and which files go where. Recipe downloads, checks, unpacks, places and records. Most programs with a static release need no code at all.

## Steps

1. Find upstream's release for x86_64 Linux. A static musl build, or a plain archive of binaries, works best. Note the exact version, the download URL and the host, and look for a published SHA-256. Without one, download the file and compute it: `recipe hash release.tar.gz`.
2. Write `NAME.rhai` in a folder you make for your own recipes, such as `/home/you/recipes/`, with the shape below.
3. Check it without running it: `recipe info /home/you/recipes/NAME.rhai` shows what it declares, and `recipe validate /home/you/recipes/NAME.rhai` checks its inputs and permissions. A host in `SOURCES` that is missing from `network` is named.
4. Add the folder: `change_sources(action="add", folder="/home/you/recipes")`. The person is asked. A folder is an absolute path.
5. `read_recipe(name="NAME")`, then `install(names=["NAME"])`. The person is asked once, and told the recipe is from that folder. Follow the run with `run_status(run="...", wait_secs=30)`.
6. Run the program from the account's path to see that it works.

A recipe of your own installs for this account only, from a folder you added.

## For everyone

The system's own recipe folder, `/var/lib/recipe/recipes`, is root's: Recipe reads it as `local` for everyone, and a folder of yours is never one of the system's sources.

1. Write and check the recipe as above. A program that runs at boot is a `kind: "system"` recipe with the output `system`, its program under `usr/` and, in its system tree, what starts it. Under systemd that is a unit, enabled with a link under `etc/systemd/system/`: `read_recipe(name="web-console", for="everyone", text=true)` shows one on EmberOS. Under OpenRC (AcornOS) it is a script `etc/init.d/NAME`, enabled with a link `etc/runlevels/default/NAME`.
2. `put_recipe(file="/home/you/recipes/NAME.rhai")`. Recipe validates it as this account, and the person is asked, with its SHA-256 and the hosts it may reach. It needs the level `change`. A recipe of that name there is replaced; to change it later, put it again.
3. `install(names=["local:NAME"], for="everyone")`: into the spare root where there are two, then `start_root` and `restart` (see `change-with-recab`).

## The shape

```rhai
const RECIPE_API = 1;
const NEEDS = #{
    outputs: #{ "package": "directory" },
    network: ["github.com:443", "release-assets.githubusercontent.com:443"],
    network_max_bytes: 8388608,
    timeout_secs: 300,
};
const ABOUT = #{
    kind: "tool", category: "utilities",
    details: "One sentence of what the program does.",
    homepage: "https://example.org/prog", license: "MIT",
    adds: #{ programs: ["prog"], menu: [] }, keeps: [],
};
const PACKAGE = #{ name: "prog", version: "1.2.3", description: "Short description" };
const UPSTREAM = #{ github: "example/prog" };
const SOURCES = #{
    release: #{
        url: "https://github.com/example/prog/releases/download/1.2.3/prog-1.2.3-x86_64-unknown-linux-musl.tar.gz",
        sha256: "0000000000000000000000000000000000000000000000000000000000000000",
    },
};
// One source: paths are inside it; its single top folder is left out.
const FILES = [
    ["prog", "bin/prog", 0o755],
    ["LICENSE", "share/licenses/prog/LICENSE"],
];
```

## Facts

- `RECIPE_API = 1` is the first line, and `NEEDS` is in every recipe. Declarations are plain data: no variables, no arithmetic.
- `package` is a Rhai keyword, so the output key is quoted.
- A package has `bin/`, `share/` and `lib/` only; a program's own files go under `lib/NAME/`.
- `UPSTREAM` says where the newest version is, so that an update check can ask; add `prefix: "v"` when the tags start with v. Where the releases are not on GitHub, define `fn latest()` instead, which returns the newest version as a string. Without either, nobody can tell whether a newer version exists.
- Every host of every `SOURCES` URL, and every redirect host, is in `network`.
- With several sources, a path starts with the source's name: `["docs/COPYING", "share/licenses/prog/COPYING"]`.
- A program that must be compiled needs a `build` function and a compiler; ask what the recipes in the system's own sources do before you write one. Real recipes to copy from: `read_recipe(name="ripgrep", text=true)`, `read_recipe(name="jq", text=true)`.
- A recipe that is wrong fails with the line to change. Nothing is installed by a failed run.
