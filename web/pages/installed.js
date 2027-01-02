// Installed: for me, for everyone, and what waits to become active for everyone.
// Every mark comes from Recipe: nothing here compares versions on its own.

import { ask, change } from "../api.js";
import { el } from "../kit/dom.js";
import { panel, button, copyForAgent, say, stack } from "../kit/panel.js";
import { table } from "../kit/table.js";
import { before, clearNotice, notice } from "../kit/before.js";
import { startRun } from "../kit/run.js";
import { adminIsOn, go, setBadge, flash } from "../kit/frame.js";
import { adminLine, changeUnderWay, placesOf, readPlaces, runsHere, says, systemName } from "../kit/shell.js";
import {
  bytes,
  counted,
  cut,
  day,
  installedOn,
  list,
  marksOf,
  mePackages,
  programPath,
  qualified,
  refusalText,
  removalWords,
  removeCommand,
  PART_OF_SYSTEM,
  titleOf,
  updateAsksMore,
} from "../kit/words.js";

// What this person did on the page, kept while it is drawn again: the upstream
// answer of the last "Check for updates", the row that was chosen, a question
// that is open.
let upstream = null;
let upstreamChecked = false;
let selection = null;
let asking = null;

export const page = {
  path: "/installed",

  async read(params) {
    const options = { auto: params.auto };
    const list = await ask("recipe.list", {}, options);
    const [places, system] = await Promise.all([readPlaces(options), systemName(options)]);
    return { list, ...places, system };
  },

  draw(data) {
    const recipes = new Map();
    for (const recipe of data.list.recipes || []) {
      if (!recipes.has(recipe.name)) recipes.set(recipe.name, recipe);
    }
    const places = placesOf(data.everyone);
    const herePackages = places.here;
    const nextPackages = places.next;
    const mine = mePackages(data.me);

    // What can be updated, as Recipe says it. For everyone it may be unknown:
    // then there is nothing for everyone in Update all, and the page says why.
    const marks = marksOf(data, places);
    const meUpdates = marks.me;
    const systemUpdates = marks.everyone;

    const updateOf = (group, name) => {
      if (group === "me") return meUpdates.find((item) => item.name === name) || null;
      if (group === "here" && systemUpdates) {
        return systemUpdates.find((item) => item.name === name) || null;
      }
      return null;
    };

    const upstreamOf = (name) => (upstream || []).find((item) => item.name === name) || null;
    const nameOf = (name) => cut(titleOf(recipes.get(name)) || name, 80);

    const dayOf = (item) => {
      const at = installedOn(item, data);
      return at ? day(at, true) : "";
    };

    const baseWords = (item) => `${data.system || "This system"} ${item.version}, the base system`;

    // What else needs this one, in the place a change for everyone goes into
    // (as the app asks `systemTarget`), whichever row is open.
    const neededBy = (name) =>
      places.target
        .filter((item) => item.name !== name && !item.base && Array.isArray(item.dependencies) && item.dependencies.includes(name))
        .map((item) => nameOf(item.name))
        .sort();

    const updateCell = (update) => {
      if (!update) return "";
      return update.reason === "recipe" ? "Update, another recipe" : `Update to ${update.to}`;
    };

    const upstreamCell = (name) => {
      const found = upstreamOf(name);
      return found && found.newer ? `upstream has ${found.latest}` : "";
    };

    // The upstream ask: every installed program that has a recipe, once.
    const checkUpstream = async () => {
      const names = [];
      for (const item of mine) names.push(qualified(data.list, item.name));
      for (const item of [...herePackages, ...nextPackages]) {
        const name = qualified(data.list, item.name);
        if (!item.base && !names.includes(name)) names.push(name);
      }
      try {
        const answer = await ask("recipe.upstream", { names }, { auto: false });
        upstream = (answer && answer.upstream) || [];
        upstreamChecked = true;
        show();
      } catch (error) {
        flash(refusalText(error));
      }
    };

    // Update all: one run for everyone first, then one for the person, at the
    // same time (a run outlives this page, so the second need not wait). A
    // newer recipe that asks for more is left out, by name, to be read on its
    // page; one whose changes Recipe does not know is included, and named.
    const forEveryone = [];
    const forMe = [];
    const leftOut = [];
    const cannotRun = [];
    const sort = (update, place) => {
      const recipe = recipes.get(update.name);
      if (recipe && !runsHere(recipe)) cannotRun.push(update);
      else if (Array.isArray(update.changes) && updateAsksMore(update)) leftOut.push(update);
      else (place === "me" ? forMe : forEveryone).push(update);
    };
    for (const update of meUpdates) sort(update, "me");
    for (const update of systemUpdates || []) sort(update, "everyone");

    // What Recipe cannot say about an update, each with its own reason: the
    // names `unknown_changes` gives (one may be no update at all), and a
    // program of the person's whose record of what it asked for is missing.
    const unknown = (data.updatesEveryone && data.updatesEveryone.unknown_changes) || [];
    const included = (name) => [...forMe, ...forEveryone].some((update) => update.name === name);
    const noRecord = "Recipe has no record of what the installed recipe asked for.";
    const unknownLines = [
      ...unknown.map((one) => ({ name: one.name, reason: one.reason })),
      ...[...forMe, ...forEveryone]
        .filter((update) => update.changes_known === false && !unknown.some((one) => one.name === update.name))
        .map((update) => ({ name: update.name, reason: noRecord })),
    ];

    // Problems Recipe names beside the updates.
    const problems = [data.updatesMe, data.updatesEveryone]
      .flatMap((answer) => (answer && answer.problems) || [])
      .filter((one, index, all) => all.findIndex((other) => other.name === one.name && other.problem === one.problem) === index);
    const updateAll = async () => {
      const ids = [];
      try {
        for (const [place, updates] of [["everyone", forEveryone], ["me", forMe]]) {
          if (!updates.length) continue;
          if (says.hostAsks) {
            // The host asks once for the whole call.
            await startRun("recipe.update", { place, names: updates.map((update) => qualified(data.list, update.name)) }, "Update all?");
            return;
          }
          const answer = await change("recipe.update", { place, names: updates.map((update) => qualified(data.list, update.name)) });
          if (answer && answer.run) ids.push(answer.run);
        }
      } catch (error) {
        flash(refusalText(error));
      }
      if (ids.length) go(`/run/${ids.join(",")}`);
    };

    // One element holds the page; drawing it again keeps press handlers working.
    const host = stack();
    // The page is drawn again for each choice; the focus stays on the control that was pressed.
    const show = () => {
      const had = host.contains(document.activeElement) ? document.activeElement : null;
      const label = had ? had.textContent : "";
      host.replaceChildren(content());
      if (!had) return;
      const again = host.querySelector("tr.sel th button") || [...host.querySelectorAll("button, a")].find((one) => one.textContent === label);
      if (again) again.focus();
    };

    const content = () => {
      const root = stack(notice());

      if (asking) {
        const { item, place } = asking;
        const placeArg = place === "me" ? "me" : "everyone";
        root.append(before({
          title: `Remove ${nameOf(item.name)} ${item.version}?`,
          happens: [...removalWords(item.name, recipes.get(item.name), place, places), asking.admin],
          command: removeCommand(item.name, place),
          go: `Remove ${nameOf(item.name)}`,
          onGo: async () => {
            if (!(await startRun("recipe.remove", { place: placeArg, name: item.name }))) {
              asking = null;
              show();
            }
          },
          onCancel: () => {
            asking = null;
            show();
          },
        }));
        return root;
      }

      // The top: what is installed, and what can be done with it as a whole.
      const meCount = mine.filter((item) => !item.base).length;
      const hereCount = herePackages.filter((item) => !item.base).length;
      const hereNames = new Set(herePackages.map((item) => item.name));
      const nextCount = nextPackages.filter((item) => !item.base).length;
      const nextOnly = nextPackages.filter((item) => !item.base && !hereNames.has(item.name)).length;
      const meSize = mine.reduce((sum, item) => sum + (Number(item.size_bytes) || 0), 0);

      const updateCount = meUpdates.length + (systemUpdates || []).length;
      setBadge("/installed", updateCount);

      let summary;
      if (!meCount && !hereCount && !nextCount) {
        summary = "Nothing is installed from recipes yet.";
      } else if (says.installedSummary) {
        summary = `${says.installedSummary(counted(meCount, "program", "programs"), meSize ? bytes(meSize) : "")}${updateCount ? ` ${updateCount} can be updated.` : ""}`;
      } else {
        summary = `${counted(meCount + hereCount, "program", "programs")}: ${meCount} for me, ${hereCount} for everyone.`;
        summary += places.more(nextOnly);
      }

      const heading = el("div", {}, el("h1", {}, "Installed"), el("p", { class: "dim" }, summary));
      if (data.everyoneProblem) {
        heading.append(el("p", { class: "dim" }, `This computer's own software could not be read: ${data.everyoneProblem}`));
      }
      if (updateCount && !says.installedSummary) {
        heading.append(el("p", { class: "dim" },
          `${counted(updateCount, "program", "programs")} can be updated now: the recipes name a newer version.`));
      }
      if (upstreamChecked) {
        const newer = (upstream || []).filter((item) => item.newer).length;
        heading.append(el("p", { class: "dim" }, newer
          ? `Upstream has a newer version than the recipe installs for ${counted(newer, "program", "programs")}. Nothing to press for those: the recipe has to be updated first.`
          : "Upstream has nothing newer than the recipes install."));
      }

      // Beside the button: what Update all leaves out, what Recipe does not
      // know, and what could not be read.
      const side = el("div", { class: "stack" });
      const actions = el("div", { class: "row" },
        button("Check for updates", { off: !mine.length && !herePackages.length && !nextPackages.length, onPress: checkUpstream }));
      if (forEveryone.length || forMe.length) {
        actions.append(button("Update all", { main: true, onPress: updateAll }));
      }
      if (leftOut.length) {
        const takes = [...forEveryone, ...forMe].map((update) => nameOf(update.name));
        const waiting = list(leftOut.map((update) => nameOf(update.name)));
        const note = el("p", { class: "dim" },
          `${takes.length ? `Update all takes ${list(takes)}. ` : ""}${waiting} ${leftOut.length > 1 ? "wait: their newer recipes ask" : "waits: its newer recipe asks"} for more. `);
        leftOut.forEach((update, index) => {
          if (index) note.append(" · ");
          note.append(el("a", { class: "l", href: `#${programPath(update.name)}` }, leftOut.length > 1 ? `See what ${nameOf(update.name)} asks` : "See what it asks"));
        });
        side.append(note);
      }
      if (cannotRun.length) {
        side.append(say(
          `Left out of Update all: ${list(cannotRun.map((update) => nameOf(update.name)))}. This system cannot run the newer recipe; each program's page says why.`,
          "dim"));
      }
      for (const one of unknownLines) {
        side.append(say(`${nameOf(one.name)}: ${one.reason}${included(one.name) ? " Update all includes it." : ""}`, "dim"));
      }
      if (data.updatesEveryoneProblem) {
        const needsAdmin = !adminIsOn() && /Permission denied/.test(data.updatesEveryoneProblem);
        const why = needsAdmin
          ? "What can be updated for everyone can be read only with administrator access. Turn it on in the top bar to see it."
          : `What can be updated for everyone could not be read: ${data.updatesEveryoneProblem}.`;
        side.append(el("p", { class: "dim" }, `${why} No mark for the system's software is shown, and Update all leaves it out.`));
      }

      root.append(el("div", { class: "hd" }, heading, actions), side);

      const underWay = changeUnderWay(data);
      if (underWay) root.append(underWay);
      if (problems.length) {
        root.append(panel("Recipe could not compare some of what is installed", { tone: "open" },
          ...problems.map((one) => say(
            one.source
              ? `The source ${one.name} has no list on this computer, so what it holds is not known: ${one.problem}`
              : `${nameOf(one.name)}: ${one.problem}`)),
          el("a", { class: "b", href: "#/sources" }, "Sources")));
      }

      // The groups: where the software is. Each says what its place means.
      const groups = [];
      if (mine.length) {
        groups.push({
          key: "me",
          place: "me",
          label: "For me",
          title: `For me · works at once, for you only · ${counted(meCount, "program", "programs")}${meSize ? `, ${bytes(meSize)}` : ""}`,
          items: mine,
        });
      }
      if (herePackages.length) {
        groups.push({
          key: "here",
          place: "here",
          label: places.label("here"),
          title: `${places.title("here")} · ${counted(hereCount, "program", "programs")}`,
          items: herePackages,
        });
      }
      if (nextPackages.length) {
        groups.push({
          key: "next",
          place: "next",
          label: places.label("next"),
          title: `${places.title("next")} · ${counted(nextCount, "program", "programs")}`,
          items: nextPackages,
        });
      }

      for (const group of groups) {
        const system = group.place !== "me";
        const columns = system
          ? [
              { name: "Name", width: "28%" },
              { name: "Version", width: "12%", hidden: true },
              { name: "Update", width: "21%" },
              { name: "Newer upstream", width: "20%", hidden: true },
              { name: "Installed", width: "12%", hidden: true },
            ]
          : [
              { name: "Name", width: "28%" },
              { name: "Version", width: "12%", hidden: true },
              { name: "Update", width: "21%" },
              { name: "Newer upstream", width: "20%", hidden: true },
              { name: "Installed", width: "12%", hidden: true },
              { name: "Size", width: "7%", hidden: true },
            ];
        const rows = group.items.map((item) => {
          let name = nameOf(item.name);
          if (item.base) {
            return system
              ? [baseWords(item), "", "", "", dayOf(item)]
              : [baseWords(item), "", "", "", "", ""];
          }
          // A library of a system group is a part that comes with the software
          // that needs it, not software of its own.
          const recipe = recipes.get(item.name);
          if (system && recipe && recipe.about && recipe.about.kind === "library") {
            const needed = neededBy(item.name);
            if (needed.length) name = `${name} · comes with ${needed.join(", ")}`;
          }
          const mark = updateOf(group.place, item.name);
          return system
            ? [name, item.version || "", updateCell(mark), upstreamCell(item.name), dayOf(item)]
            : [
                name,
                item.version || "",
                updateCell(mark),
                upstreamCell(item.name),
                day(item.installed_on, true),
                item.size_bytes ? bytes(item.size_bytes) : "",
              ];
        });
        const chosen = selection && selection.group === group.key
          ? group.items.findIndex((item) => item.name === selection.name)
          : -1;
        const groupTitle = says.installedGroup === "" ? "" : group.title;
        if (groupTitle) root.append(el("h2", {}, groupTitle));
        root.append(table(columns, rows, {
          label: group.label,
          chosen,
          onChoose: (index) => {
            if (!rows[index]) return;
            selection = { group: group.key, name: group.items[index].name };
            show();
          },
        }));
      }

      const base = says.baseNote(data.system);
      if (base) root.append(el("p", { class: "dim" }, base));

      if (!groups.length) {
        root.append(panel("Nothing installed from recipes yet", {},
          el("p", { class: "dim" }, says.nothingInstalled),
          el("a", { class: "b", href: "#/browse" }, "Browse the recipes")));
      }

      // The row chosen in a table: one panel for it, sticky above the status line.
      if (selection) {
        const group = groups.find((each) => each.key === selection.group);
        const item = group && group.items.find((each) => each.name === selection.name);
        if (item) {
          const place = group.place;
          const placeArg = place === "me" ? "me" : "everyone";
          const recipe = recipes.get(item.name);
          const name = nameOf(item.name);
          const mark = updateOf(place, item.name);
          const blocked = place === "me" || item.base ? [] : neededBy(item.name);
          const parts = [];
          let about;
          if (item.base) {
            about = places.baseAbout;
          } else {
            about = recipe ? `${cut(recipe.description || "", 300)}` : item.part_of_system
                ? ""
                : "Its recipe is gone: no recipe for it is in the collection or the added sources any more — add the folder or source it came from to update it.";
            // A description has no full stop of its own.
            if (about && !/[.!?…]$/.test(about)) about += ".";
            if (item.part_of_system) about = `${about} ${PART_OF_SYSTEM}`.trim();
            if (places.onePlace) about += "";
            else if (place === "me") about += " It is in your own store: only you have it.";
            else about += places.about(place);
            if (blocked.length) {
              about += ` Needed by: ${blocked.join(", ")}. It cannot be removed while ${blocked.length === 1 ? "it is" : "they are"} installed: remove ${blocked.length === 1 ? "it" : "them"} first.`;
            }
          }
          if (mark) {
            const what = mark.reason === "recipe"
              ? `the recipe has changed for the installed version ${item.version}`
              : `the recipe installs ${mark.to}`;
            parts.push(el("p", {}, el("strong", {}, `Update: ${what}.${places.change(place)}`)));
          }
          const actionsRow = el("div", { class: "row" });
          if (!item.base) {
            actionsRow.append(el("a", { class: "b", href: `#${programPath(item.name)}` }, "Its page"));
          }
          if (item.base) {
            actionsRow.append(button("Check for updates", { main: true, onPress: () => go(places.basePage) }));
          }
          if (!item.base && !item.part_of_system && !blocked.length) {
            actionsRow.append(button(says.hostAsks ? "Remove" : "Remove…", {
              onPress: async () => {
                if (says.hostAsks) {
                  await startRun("recipe.remove", { place: placeArg, name: item.name }, `Remove ${name}?`);
                  return;
                }
                asking = { item, place, admin: place === "me" ? "" : await adminLine() };
                show();
              },
            }));
          }
          if (mark) {
            actionsRow.append(button("Update", {
              main: true,
              onPress: async () => {
                if (updateAsksMore(mark)) {
                  flash(`${name} may use more than before. Read what changes, then press Update.`);
                  go(programPath(item.name));
                  return;
                }
                if (says.hostAsks) {
                  await startRun("recipe.update", { place: placeArg, names: [qualified(data.list, item.name)] }, `Update ${name}?`);
                  return;
                }
                try {
                  const answer = await change("recipe.update", { place: placeArg, names: [qualified(data.list, item.name)] });
                  if (answer && answer.run) go(`/run/${answer.run}`);
                } catch (error) {
                  flash(refusalText(error));
                }
              },
            }));
          }
          parts.unshift(el("div", { class: "row", style: "flex-wrap:wrap" },
            el("div", { style: "flex:1 1 420px" },
              el("h2", {}, `${name} ${item.base ? "" : item.version || ""}`.trim()),
              el("p", { class: "dim" }, about)),
            actionsRow));
          root.append(el("section", { class: "panel sticky" }, ...parts));
        }
      }
      return root;
    };

    show();
    return host;
  },

  // A question that is open is not taken away by a read of the page's own.
  holds() {
    return asking !== null;
  },

  leave() {
    asking = null;
    clearNotice();
  },

  // Nothing of one person is left for the next.
  forget() {
    upstream = null;
    upstreamChecked = false;
    selection = null;
    asking = null;
    clearNotice();
  },
};
