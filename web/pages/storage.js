// Storage: what Recipe holds on disk, by kind, with a way to remove each, and
// what was done. Recipe reports the person's store; the system's own software
// has no size.

import { ask } from "../api.js";
import { el } from "../kit/dom.js";
import { panel, button, head, stack } from "../kit/panel.js";
import { startRun } from "../kit/run.js";
import { notice, clearNotice } from "../kit/before.js";
import { placesOf, says, wentInto } from "../kit/shell.js";
import { bytes, cut, day, qualified, soft, titleOf } from "../kit/words.js";

// "today at 09:12", or the date and the time.
function whenWords(seconds) {
  const date = new Date(Number(seconds) * 1000);
  const time = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit" }).format(date);
  if (date.toDateString() === new Date().toDateString()) return `today at ${time}`;
  return `${day(seconds, true)} at ${time}`;
}

const nameOf = (recipes, name) => cut(titleOf(recipes.find((recipe) => recipe.name === name)) || name, 80);

// One line of `recipe history`, as a sentence.
function historySentence(recipes, entry) {
  const name = nameOf(recipes, entry.package);
  const what = String(entry.what || "");
  if (what === "install") {
    let words = entry.from && entry.from !== entry.to
      ? `Installed ${name} ${entry.to}, over ${entry.from}`
      : `Installed ${name} ${entry.to}`;
    if (entry.source) words += `, from ${entry.source}`;
    return words;
  }
  if (what === "update") {
    let words = entry.from && entry.from !== entry.to
      ? `Updated ${name} from ${entry.from} to ${entry.to}`
      : `Updated ${name} to ${entry.to}`;
    if (entry.source) words += `, from ${entry.source}`;
    return words;
  }
  if (what === "remove") return entry.from ? `Removed ${name} ${entry.from}` : `Removed ${name}`;
  return entry.package ? `${entry.what} ${entry.package}` : String(entry.what || "");
}

export const page = {
  path: "/storage",

  async read(params) {
    const options = { auto: params.auto };
    const list = await ask("recipe.list", {}, options);
    const storage = await ask("recipe.storage", {}, options);
    const alone = placesOf().onePlace;
    const [history, historyEveryone, everyone] = await Promise.all([
      soft(ask("recipe.history", { place: "me" }, options)),
      alone ? { answer: null, problem: "" } : soft(ask("recipe.history", { place: "everyone" }, options)),
      alone ? { answer: null, problem: "" } : soft(ask("recipe.installed", { place: "everyone" }, options)),
    ]);
    return {
      list,
      storage,
      history: history.answer,
      historyProblem: history.problem,
      historyEveryone: historyEveryone.answer,
      historyEveryoneProblem: historyEveryone.problem,
      everyone: everyone.answer,
    };
  },

  draw(data) {
    const recipes = data.list.recipes || [];
    const kinds = data.storage.kinds || [];
    const total = Number(data.storage.total_bytes) || kinds.reduce((sum, kind) => sum + (Number(kind.bytes) || 0), 0);

    const kindOf = (name) => kinds.find((kind) => kind.kind === name) || { kind: name, bytes: 0, removable: false, programs: [] };

    const notInstalled = ["downloaded", "built", "kept", "unfinished"]
      .reduce((sum, name) => sum + (Number(kindOf(name).bytes) || 0), 0);

    // The system's software has no store of its own that Recipe reports.
    const hasSystem = Boolean(data.everyone);

    const root = stack(notice());

    const named = (name) => qualified(data.list, name);

    root.append(head(
      says.storageTitle(bytes(total)),
      says.storageHead,
      [button("Clean up everything not installed", { off: notInstalled === 0, onPress: () => startRun("recipe.cleanup", {}) })]));

    // One line for each of the seven kinds, with its programs and what removes it.
    const kindWords = {
      installed: "The files of what is installed. A program is removed from Installed.",
      downloaded: "Downloads of programs that are not installed.",
      built: "Build material and results of programs that are not installed.",
      kept: "Downloads and build material of installed programs that have the keep option.",
      unfinished: "What a run that was interrupted left behind.",
      build_image: "The cached compiler image. It is fetched again when a recipe needs it.",
      logs: "Diagnostic logs of runs.",
    };
    const order = ["installed", "downloaded", "built", "kept", "unfinished", "build_image", "logs"];

    const panelBody = el("section", { class: "panel rows" });
    for (const name of order) {
      const kind = kinds.find((each) => each.kind === name);
      if (!kind) continue;
      let words = kindWords[name] || name;
      if (kind.path) words += ` In ${kind.path}.`;

      const action = el("span", { class: "end" });
      const programs = kind.programs || [];
      if (name === "installed") {
        action.append(el("a", { class: "b", href: "#/installed" }, "Show what is installed"));
      } else if (name === "build_image") {
        const remove = button("Remove", {
          off: !kind.removable || !kind.bytes,
          onPress: () => startRun("recipe.remove-image", {}),
        });
        if (!kind.removable) remove.title = "This image was installed with the system";
        action.append(remove);
      } else if (name === "logs") {
        action.append(button("Remove", {
          off: !kind.removable || !kind.bytes,
          onPress: () => startRun("recipe.cleanup-logs", {}),
        }));
      } else if (name === "downloaded" || name === "built") {
        action.append(button("Remove", {
          off: !kind.removable || !kind.bytes,
          onPress: () => startRun("recipe.cleanup", { what: name === "downloaded" ? "downloads" : "build" }),
        }));
      } else if (!programs.length) {
        // Kept by choice and unfinished runs are removed one program at a time, below.
        action.append(button("Remove", { off: true }));
      }

      panelBody.append(el("div", { class: "r st" },
        el("div", {},
          el("strong", {}, name === "installed" ? "Installed programs"
            : name === "downloaded" ? "Downloaded"
            : name === "built" ? "Built"
            : name === "kept" ? "Kept by choice"
            : name === "unfinished" ? "Unfinished runs"
            : name === "build_image" ? "Build image"
            : name === "logs" ? "Logs" : kind.kind),
          el("small", {}, words)),
        el("span", {}, bytes(kind.bytes)),
        action));

      // Each program of a kind that is removed one at a time.
      if (["downloaded", "built", "kept", "unfinished"].includes(name)) {
        for (const program of programs) {
          // What a run of this moment is working in has no program's name yet.
          if (String(program.name).startsWith(".")) continue;
          const what = name === "downloaded" ? { name: named(program.name), what: "downloads" }
            : name === "kept" ? { name: named(program.name) }
            : { name: named(program.name), what: "build" };
          panelBody.append(el("div", { class: "r st" },
            el("div", {}, el("small", {}, nameOf(recipes, program.name))),
            el("span", { class: "dim" }, bytes(program.bytes)),
            el("span", { class: "end" },
              button("Remove", {
                off: !kind.removable,
                onPress: () => startRun("recipe.cleanup", what),
              }))));
        }
      }
    }
    root.append(panelBody);

    if (hasSystem) {
      root.append(panel("Software of the system", {}, el("p", { class: "dim" }, "Recipe reports no size for the system's own software.")));
    }

    // What was done, newest first across the stores.
    const done = [];
    let known = false;
    if (data.history && Array.isArray(data.history.history)) {
      known = true;
      for (const entry of data.history.history) done.push({ entry, place: "for me" });
    }
    if (data.historyEveryone && Array.isArray(data.historyEveryone.history)) {
      known = true;
      for (const entry of data.historyEveryone.history) done.push({ entry, place: `for everyone${wentInto(entry)}` });
    }
    done.sort((left, right) => (Number(right.entry.at) || 0) - (Number(left.entry.at) || 0));

    root.append(el("div", { class: "row" }, el("h2", {}, "What was done"),
      el("span", { class: "dim" }, "Newest first. Recipe keeps the newest entries of this record.")));
    const historyBody = el("section", { class: "panel rows" });
    if (done.length) {
      for (const each of done) {
        historyBody.append(el("div", { class: "r need" },
          el("div", {}, el("strong", {}, historySentence(recipes, each.entry))),
          el("span", { class: "dim end" }, placesOf().onePlace ? whenWords(each.entry.at) : `${whenWords(each.entry.at)} · ${each.place}`)));
      }
    } else {
      historyBody.append(el("p", { class: "dim" }, known
        ? "Nothing has been done to the installed software yet"
        : "Recipe could not say what was done."));
    }
    if (data.historyProblem) {
      historyBody.append(el("p", { class: "dim" }, `What was done for you could not be read: ${data.historyProblem}`));
    }
    if (data.historyEveryoneProblem) {
      historyBody.append(el("p", { class: "dim" }, `What was done for everyone could not be read: ${data.historyEveryoneProblem}`));
    }
    root.append(historyBody);

    return root;
  },

  leave() {
    clearNotice();
  },
};
