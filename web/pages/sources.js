// Sources: where recipes come from, fetching their lists again, adding one,
// and removing one. A recipe of a source is named SOURCE:NAME.

import { ask } from "../api.js";
import { el } from "../kit/dom.js";
import { panel, button, head, stack, copyForAgent } from "../kit/panel.js";
import { before, clearNotice, notice } from "../kit/before.js";
import { startRun } from "../kit/run.js";
import { go } from "../kit/frame.js";
import { removeSourceCommand, says } from "../kit/shell.js";
import { counted, cut, day, originName } from "../kit/words.js";

// Browse's filter, kept in the tab so that "Show its recipes" arrives filtered.
const SOURCE_FILTER = "browse.source";

// What the person typed or opened here, kept while the page is read again.
let adding = false;
let address = "";
let folder = "";
let asking = null;

function originState(origin) {
  if (origin.problem) return cut(origin.problem, 300);
  if (origin.kind !== "remote") return says.folderOwn;
  if (!origin.checked) return "Its list was never fetched";
  const fetched = new Date(origin.checked * 1000);
  if (fetched.toDateString() === new Date().toDateString()) {
    const time = fetched.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
    return `Its list was fetched today at ${time}`;
  }
  return `Its list was fetched on ${day(origin.checked, true)}`;
}

function rememberSourceFilter(name) {
  try {
    sessionStorage.setItem(SOURCE_FILTER, name);
  } catch {
    // Browse starts with all sources then.
  }
}

export const page = {
  path: "/sources",

  async read() {
    const listAnswer = await ask("recipe.list", {});
    return { list: listAnswer };
  },

  draw(data) {
    const origins = data.list.sources || [];
    const problems = data.list.problems || [];
    const recipes = data.list.recipes || [];

    const countFrom = (origin) => recipes.filter((recipe) => recipe.source === origin && (!recipe.about || recipe.about.kind !== "library")).length;

    // A form, so that Enter adds too, and the button is on only while there is
    // something to add.
    const addForm = (label, placeholder, value, setValue, text, field) => {
      const box = el("input", {
        class: "f",
        type: "text",
        name: field,
        "aria-label": label,
        placeholder,
        value,
        style: "flex: 1 1 320px",
      });
      const add = el("button", { class: "b p", type: "submit" }, text);
      add.disabled = !value;
      box.addEventListener("input", () => {
        setValue(box.value.trim());
        add.disabled = !box.value.trim();
      });
      const form = el("form", { class: "row" }, box, add);
      form.addEventListener("submit", async (event) => {
        event.preventDefault();
        const value = box.value.trim();
        if (!value || add.disabled) return;
        add.disabled = true;
        await startRun("recipe.source-add", { [field]: value }, `Add the source ${cut(value, 60)}?`);
        if (add.isConnected) add.disabled = !box.value.trim();
      });
      return form;
    };

    const root = stack(notice());

    const render = () => {
      root.replaceChildren(notice());

      if (asking) {
        const origin = origins.find((each) => each.name === asking) || { name: asking };
        root.append(before({
          title: `Remove the source ${originName(origin)}?`,
          happens: "Its recipes are no longer offered. What was installed from it stays installed.",
          command: removeSourceCommand(asking),
          go: `Remove ${originName(origin)}`,
          onGo: async () => {
            if (!(await startRun("recipe.source-remove", { name: asking }))) {
              asking = null;
              render();
            }
          },
          onCancel: () => {
            asking = null;
            render();
          },
        }));
        return;
      }

      root.append(head(
        "Sources",
        says.sourcesHead,
        [button("Fetch all again", { onPress: () => startRun("recipe.refresh", {}) }),
          button("Add a source…", { onPress: () => { adding = !adding; render(); } })]));

      if (adding) {
        root.append(panel("Add a source", {},
          el("p", { class: "dim" }, "A repository of recipes is fetched and its list read again when it changes. A folder is read as it is; Recipe can read recipes of your own from one."),
          addForm("The address of a repository of recipes", "https://…", address, (value) => { address = value; }, "Add this address", "address"),
          addForm(says.folderLabel, says.folderPlaceholder, folder, (value) => { folder = value; }, "Add this folder", "folder"),
          el("p", { class: "dim" }, says.folderNote)));
      }

      const own = origins.find((origin) => origin.name === "local");
      if (says.ownRecipes && own && own.path) {
        root.append(panel("Use your own recipes, and your own agent", {},
          el("p", {}, "An agent that writes or fixes recipes must be pointed at the recipes root: the folder whose recipes Recipe really reads. Copy for agent gives it that folder and how a recipe is written."),
          el("div", { class: "row" },
            button("Add my recipe folder…", { onPress: () => { adding = true; render(); } }),
            copyForAgent(() => [
              `Write or fix recipes in ${own.path}: one .rhai file for each recipe. Recipe reads the recipes in that folder and no other.`,
              "Check a recipe you wrote with: recipe info FILE.rhai",
            ].join("\n")))));
      }

      for (const origin of origins) {
        const recipesHere = countFrom(origin.name);
        const title = originName(origin);
        const twin = origins.some((other) => other !== origin && originName(other) === title);
        const body = el("div", { style: "flex: 1 1 340px;min-width:0" },
          el("h2", {}, twin ? `${title} (${origin.name})` : title),
          el("p", { class: "dim m" }, cut(origin.kind === "remote" ? origin.address : origin.path, 200)),
          el("p", { class: origin.problem ? "warn" : "" },
            `${counted(recipesHere, "recipe", "recipes")}. ${originState(origin)}.`));
        const actions = [];
        if (recipesHere) {
          actions.push(button("Show its recipes", {
            onPress: () => {
              rememberSourceFilter(origin.name);
              go("/browse");
            },
          }));
        }
        if (origin.kind === "remote") {
          actions.push(button("Fetch again", { onPress: () => startRun("recipe.refresh", { source: origin.name }) }));
        }
        if (origin.name !== "local" && origin.name !== "image" && origin.kind !== "release") {
          actions.push(button(says.hostAsks ? "Remove" : "Remove…", {
            onPress: () => {
              if (says.hostAsks) return startRun("recipe.source-remove", { name: origin.name }, `Remove the source ${cut(originName(origin), 60)}?`);
              asking = origin.name;
              render();
            },
          }));
        }
        root.append(el("section", { class: "panel" }, el("div", { class: "row" }, body, ...actions)));
      }

      if (!origins.length) {
        root.append(panel("recipe named no source", {},
          el("p", { class: "dim" }, "Recipe answered with no source at all. Add one above to give it recipes.")));
      }

      if (problems.length) {
        const body = panel(counted(problems.length, "recipe could not be read", "recipes could not be read"), {},
          el("p", { class: "dim" }, "They are not offered until they can be."));
        for (const problem of problems) {
          const file = String(problem.path || "").split("/").pop();
          body.append(el("div", { class: "row", style: "align-items:flex-start" },
            el("span", { class: "m", style: "min-width:130px" }, file),
            el("span", { style: "flex:1 1 240px" }, cut(problem.problem || "", 300))));
        }
        root.append(body);
      }
    };

    render();
    return root;
  },

  // A question that is open, or an address that was typed, is not taken away
  // by a read of the page's own.
  holds() {
    return asking !== null;
  },

  leave() {
    asking = null;
    clearNotice();
  },

  // Nothing of one person is left for the next.
  forget() {
    adding = false;
    address = "";
    folder = "";
    asking = null;
    clearNotice();
  },
};
