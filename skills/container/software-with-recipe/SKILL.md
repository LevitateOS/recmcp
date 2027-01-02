---
name: software-with-recipe
description: Find, install, update and remove software in this container with Recipe. Use when the person wants a program in the container.
---

# Software with Recipe

Software here comes from recipes, through these tools and not through the container's other package tools.

## Steps

1. `find_recipes(words="ripgrep")` lists the recipes in the added sources that can be installed, 20 at a time. `all` also lists what cannot, with the reason.
2. `read_recipe(name="ripgrep")` says what it adds, the hosts it reaches, its download size and what it keeps.
3. `install(names=["ripgrep"])`, `update(names=["ripgrep"])` and `remove(names=["ripgrep"])` ask the person once, with the whole list. Do not ask them first. After a no, do not try again unless they bring it up.
4. Each returns a run at once. `run_status(run="...", wait_secs=30)` waits for news and gives the end. A run goes on after the connection ends.
5. What is installed is on the path of `run_command(command="rg --version")`.

No recipe for the program? Use the skill `write-a-recipe`.

## Facts

- `history()` says what was installed, updated and removed in this container, newest first.
- `installed()` lists what is installed and which programs have an update.
- `container(what="storage")` shows what takes space; `clean_up(what="downloads")` deletes downloads and build leftovers.
- `containerfile()` gives the text of a Containerfile that installs the same programs in a new image. It builds nothing.
