---
name: write-a-recipe
description: Write a Recipe recipe for a program that has none, check it, and install it in this container. Use when find_recipes has nothing for a program the person wants.
---

# Write a recipe for a program that has none

A recipe is a Rhai file of plain declarations: where the program comes from, its checksum, and which files go where. Most programs with a static release need no code at all.

## Steps

1. Find upstream's release for x86_64 Linux, a static musl build or a plain archive of binaries. Note the version, the download URL, its host and the published SHA-256. Without one, download the file with `run_command(command="curl -fLo /tmp/release.tgz URL")` and compute it with `run_command(command="sha256sum /tmp/release.tgz")`.
2. Write the recipe: `write_file(path="/work/recipes/NAME.rhai", text="...")`, with the shape below. The person is asked, as for a command.
3. Add the folder: `change_sources(action="add", folder="/work/recipes")`. The person is asked.
4. `read_recipe(name="NAME")` shows what Recipe understood, and names a host that is missing from `network`.
5. `install(names=["NAME"])`, then `run_status(run="...", wait_secs=30)`. Run the program with `run_command` to see that it works.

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
- `UPSTREAM` says where the newest version is, so that an update check can ask; add `prefix: "v"` when the tags start with v. Where the releases are not on GitHub, define `fn latest()` instead, which returns the newest version as a string. Without either, nobody can tell whether a newer version exists.
- Every host of every `SOURCES` URL, and every redirect host, is in `network`.
- With several sources, a path starts with the source's name: `["docs/COPYING", "share/licenses/prog/COPYING"]`.
- A program that must be compiled needs a `build` function and a compiler — not in this container: write recipes for ready-made releases here. Real recipes to copy from: `read_recipe(name="ripgrep", text=true)`.
- The container has musl: take static or musl builds.
