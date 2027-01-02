// Browse the recipes: the search, the source and the kind, then the recipes.
// Install and Update start at once; an update that asks for more opens the
// program's page instead.

import { ask } from "../api.js";
import { el } from "../kit/dom.js";
import { button, stack } from "../kit/panel.js";
import { startRun } from "../kit/run.js";
import { go, flash } from "../kit/frame.js";
import { notice, clearNotice } from "../kit/before.js";
import { placesOf, readPlaces, runsHere, says, unrunnable } from "../kit/shell.js";
import {
  categoryTitle,
  counted,
  cut,
  marksOf,
  mePackages,
  originName,
  programPath,
  qualified,
  systemOnly,
  titleOf,
  updateAsksMore,
} from "../kit/words.js";

const SOURCE_FILTER = "browse.source";

// What the person typed and chose here, kept while the page is read again.
let search = "";
let category = "";
let showAll = false;

function rememberSource(name) {
  try {
    if (name) sessionStorage.setItem(SOURCE_FILTER, name);
    else sessionStorage.removeItem(SOURCE_FILTER);
  } catch {
    // The filter is a convenience only.
  }
}

function rememberedSource() {
  try {
    return sessionStorage.getItem(SOURCE_FILTER) || "";
  } catch {
    return "";
  }
}

export const page = {
  path: "/browse",

  async read(params) {
    const options = { auto: params.auto };
    const list = await ask("recipe.list", {}, options);
    return { list, ...(await readPlaces(options)) };
  },

  draw(data) {
    const recipes = (data.list.recipes || []).filter((recipe) => !recipe.about || recipe.about.kind !== "library");
    const origins = data.list.sources || [];

    const sourcesUsed = new Set(recipes.map((recipe) => recipe.source));

    const places = placesOf(data.everyone);
    const meHeld = new Map(mePackages(data.me).map((item) => [item.name, item]));
    const computerHeld = new Map(places.here.map((item) => [item.name, item]));
    const nextHeld = new Map(places.next.map((item) => [item.name, item]));

    const marks = marksOf(data, places);
    const updateFor = (name) => {
      const own = marks.me.find((update) => update.name === name);
      if (own) return { update: own, place: "me" };
      const system = marks.everyone && marks.everyone.find((update) => update.name === name);
      return system ? { update: system, place: "everyone" } : null;
    };

    const system = systemOnly(recipes);

    const installPlace = (name) => {
      if (!meHeld.has(name) && !system.has(name)) return "me";
      if (!computerHeld.has(name) && !nextHeld.has(name)) return "everyone";
      return null;
    };

    const start = (op, name, place) => {
      const named = qualified(data.list, name);
      const about = `${op === "recipe.install" ? "Install" : "Update"} ${titleOf(recipes.find((recipe) => recipe.name === name) || { name })}?`;
      return startRun(op, op === "recipe.install" ? { place, name: named } : { place, names: [named] }, about);
    };

    const fromRow = (name, place) => {
      const found = updateFor(name);
      if (found && updateAsksMore(found.update)) {
        flash(`${titleOf(recipes.find((recipe) => recipe.name === name) || { name })} may use more than before. Read what changes, then press Update.`);
        go(programPath(name));
        return;
      }
      return start("recipe.update", name, place);
    };

    let origin = rememberedSource();
    if (origin && !origins.some((each) => each.name === origin)) origin = "";

    const held = (name) => meHeld.has(name) || computerHeld.has(name) || nextHeld.has(name);
    const listRoot = el("section", { class: "panel rows" });
    const footer = el("p", { class: "dim" });

    const title = el("h1", {}, says.browseTitle);
    const subtitle = el("p", { class: "dim" }, says.header);
    const root = stack(notice());

    const paint = () => {
      const from = origins.find((each) => each.name === origin);
      title.textContent = search ? `Search: ${search}` : category ? categoryTitle(category) : says.browseTitle;
      let words = says.header;
      if (search && category) words = `Only in ${categoryTitle(category)}. ${words}`;
      if (from) words = `Only what ${originName(from)} has. ${words}`;
      subtitle.textContent = words;

      listRoot.replaceChildren();
      footer.replaceChildren();
      const needle = search.toLowerCase();
      const shownRecipes = recipes.filter((recipe) => {
        if (category && recipe.about && recipe.about.category !== category) return false;
        if (origin && recipe.source !== origin) return false;
        if (says.onlyRunnable && !showAll && !runsHere(recipe) && !held(recipe.name)) return false;
        if (!needle) return true;
        return [recipe.name, titleOf(recipe), recipe.description || ""]
          .some((text) => String(text).toLowerCase().includes(needle));
      });

      if (!shownRecipes.length) {
        const why = search
          ? `No recipe in the added sources matches “${search}”. Your own agent can write one — see Sources.`
          : "No recipes in the added sources yet. Your own agent can write one — see Sources.";
        listRoot.append(el("div", { class: "r", style: "justify-items:center;padding:22px" },
          el("span", { class: "dim" }, why)));
        return;
      }

      shownRecipes.sort((left, right) => titleOf(left).localeCompare(titleOf(right)));
      for (const recipe of shownRecipes) {
        const name = recipe.name;
        const found = updateFor(name);
        const isHeld = held(name);
        const unavailable = runsHere(recipe) ? "" : unrunnable(recipe) || says.unavailable;
        const from = origins.find((each) => each.name === recipe.source);

        const words = el("div", {},
          el("a", { href: `#${programPath(name)}` }, el("strong", {}, cut(titleOf(recipe), 80))),
          el("p", {}, cut(recipe.description || "", 300)));
        if (recipe.about && /^proprietary/i.test(String(recipe.about.license || ""))) {
          words.append(el("p", { class: "warn" }, "Proprietary software"));
        }
        if (unavailable && !held(name)) words.append(el("p", { class: "dim" }, cut(unavailable, 300)));

        const where = el("div", { class: "dim hp" });
        where.append(categoryTitle(recipe.about && recipe.about.category));
        if (sourcesUsed.size > 1 && from) {
          where.append(el("br"), `from ${originName(from)}`);
        }

        const end = el("span", { class: "end" });
        if (found) {
          end.append(button("Update", { onPress: () => fromRow(name, found.place) }));
        } else if (!isHeld && unavailable) {
          end.append(el("span", { class: "dim" }, "Not available"));
        } else if (!isHeld) {
          const place = installPlace(name);
          if (place) end.append(button("Install", { onPress: () => start("recipe.install", name, place) }));
        } else if (nextHeld.has(name) && !meHeld.has(name) && !computerHeld.has(name)) {
          end.append(el("span", { class: "dim" }, places.nextShort));
        } else {
          end.append(el("span", { class: "dim" }, "Installed"));
        }

        listRoot.append(el("div", { class: "r br" },
          el("span", { class: "tile", "aria-hidden": "true" }, titleOf(recipe).slice(0, 1).toLowerCase()),
          words,
          where,
          el("span", { class: "dim hp" }, recipe.version || ""),
          end));
      }
      if (says.onlyRunnable) {
        const hidden = recipes.filter((recipe) => !runsHere(recipe) && !held(recipe.name)).length;
        const here = recipes.length - hidden;
        footer.append(`${counted(here, "program runs", "programs run")} here. `);
        if (hidden || showAll) {
          if (!showAll) footer.append(`${counted(hidden, "more recipe cannot", "more recipes cannot")} run on this system. `);
          footer.append(el("button", { class: "l", type: "button", onclick: () => { showAll = !showAll; paint(); } },
            showAll ? "Show only what runs here" : "Show all, with the reason for each"));
        }
      }
    };

    const searchBox = el("input", {
      class: "f",
      type: "search",
      "aria-label": "Search software",
      placeholder: "Search by name or by what it does",
      value: search,
      style: "flex: 1 1 300px",
      onInput: (event) => {
        search = event.target.value.trim();
        paint();
      },
    });

    const sourceBox = el("select", {
      class: "f grow",
      "aria-label": "Recipes from",
      onChange: (event) => {
        origin = event.target.value;
        rememberSource(origin);
        paint();
      },
    }, el("option", { value: "" }, "From all sources"));
    for (const each of origins) {
      if (!recipes.some((recipe) => recipe.source === each.name)) continue;
      sourceBox.append(el("option", { value: each.name }, `From ${originName(each)}`));
    }
    sourceBox.value = origin;
    const sourceChoice = says.loneSource || origins.filter((each) => recipes.some((recipe) => recipe.source === each.name)).length > 1;

    const kindBox = el("select", {
      class: "f grow",
      "aria-label": "Kind of software",
      onChange: (event) => {
        category = event.target.value;
        paint();
      },
    }, el("option", { value: "" }, "All kinds"));
    const kinds = [];
    for (const recipe of recipes) {
      const id = recipe.about && recipe.about.category;
      if (id && !kinds.includes(id)) kinds.push(id);
    }
    for (const id of kinds) kindBox.append(el("option", { value: id }, categoryTitle(id)));
    kindBox.value = category;

    paint();

    root.append(el("div", { class: "hd" }, el("div", {}, title, subtitle)));
    root.append(el("div", { class: "row" }, searchBox, sourceChoice ? sourceBox : null, kindBox));
    root.append(listRoot, footer);
    return root;
  },

  leave() {
    clearNotice();
  },

  // Nothing of one person is left for the next.
  forget() {
    search = "";
    category = "";
    showAll = false;
    clearNotice();
    rememberSource("");
  },
};
