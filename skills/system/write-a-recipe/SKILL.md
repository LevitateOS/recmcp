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

A recipe of your own installs for this account only. A recipe for everyone must be in one of the system's own sources, which the person adds.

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
- Every host of every `SOURCES` URL, and every redirect host, is in `network`.
- With several sources, a path starts with the source's name: `["docs/COPYING", "share/licenses/prog/COPYING"]`.
- A program that must be compiled needs `build(src, out)` code and a compiler; ask what the recipes in the system's own sources do before you write one. Real recipes to copy from: `read_recipe(name="ripgrep", text=true)`, `read_recipe(name="jq", text=true)`.
- A recipe that is wrong fails with the line to change. Nothing is installed by a failed run.
