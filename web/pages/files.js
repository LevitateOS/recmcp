// Files: folders and text files of the container, to read, not to change.
// What a file holds is a stranger's text: it is shown as characters, cut where
// it is long, and the page says so.

import { ask, hello } from "../api.js";
import { el } from "../kit/dom.js";
import { readAgain } from "../kit/frame.js";
import { button, copyForAgent, panel, stack } from "../kit/panel.js";
import { notice } from "../kit/before.js";
import { toAgent } from "../kit/shell.js";
import { bytes, cut, day, quiet, refusalText } from "../kit/words.js";

const WINDOW = 200;

// What the person chose here, kept while the page is read again.
let folder = "";
let fileName = "";
let from = 1;
let started = null;
let said = "";

// A small text file is not "1 KiB".
const sizeOf = (size) => (Number(size) < 1024 ? `${Number(size) || 0} B` : bytes(size));

const join = (base, name) => `${base.replace(/\/+$/, "")}/${name}`;
const parentOf = (path) => {
  const up = path.replace(/\/+$/, "").replace(/\/[^/]*$/, "");
  return up || "/";
};

function stamp(seconds) {
  const date = new Date(Number(seconds) * 1000);
  if (!Number.isFinite(date.getTime()) || Number(seconds) <= 0) return "";
  if (date.toDateString() === new Date().toDateString()) {
    return new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit", hour12: false }).format(date);
  }
  return day(seconds, true).replace(/ \d{4}$/, "");
}

export const page = {
  path: "/files",

  async read(params) {
    // A path from outside (`show {"page":"files","path":…}`) is taken once.
    if (params && typeof params.path === "string" && params.path && params.path !== started) {
      started = params.path;
      folder = params.path;
      fileName = "";
      from = 1;
    }
    const options = { auto: params && params.auto };
    const about = await quiet(ask("container.about", {}, options));
    const named = (about && about.folders) || {};
    const roots = [named.work, named.home].filter((one) => typeof one === "string");
    if (!folder) folder = roots[0] || "/";
    let listing;
    try {
      listing = await ask("files.list", { path: folder }, options);
    } catch (error) {
      // A path that names a file opens it inside its folder.
      const found = await quiet(ask("files.read", { path: folder }, options));
      if (!found || typeof found.text !== "string") throw error;
      fileName = folder.split("/").pop();
      folder = parentOf(folder);
      from = 1;
      listing = await ask("files.list", { path: folder }, options);
    }
    let file = null;
    let problem = "";
    if (fileName) {
      try {
        file = await ask("files.read", { path: join(folder, fileName), from_line: from, lines: WINDOW }, options);
      } catch (error) {
        problem = refusalText(error);
      }
    }
    const me = await quiet(hello());
    return { listing, file, problem, roots, home: named.home || roots[0] || "/", container: (me && me.system) || "" };
  },

  draw(data) {
    const root = stack(notice());
    const open = (path) => {
      folder = path;
      fileName = "";
      from = 1;
      said = "";
      readAgain();
    };
    const choose = (name) => {
      fileName = name;
      from = 1;
      said = "";
      readAgain();
    };

    const places = [];
    for (const path of data.roots.length ? data.roots : [folder]) {
      places.push(button(path === data.home && data.roots.length > 1 ? "Home" : cut(path, 40), { onPress: () => open(path) }));
    }
    places.push(button("Up", { off: folder === "/", onPress: () => open(parentOf(folder)) }));
    root.append(el("div", { class: "hd" },
      el("div", {}, el("h1", {}, "Files"), el("p", { class: "m", style: "overflow-wrap:anywhere" }, cut(folder, 200))),
      el("div", { class: "row" }, ...places)));

    const entries = data.listing && data.listing.kind === "folder" ? data.listing.entries || [] : null;
    if (!entries) {
      root.append(panel("This is not a folder", { tone: "open" },
        el("p", {}, cut(data.listing && (data.listing.leads_to ? `It is a link that leads to ${data.listing.leads_to}.` : data.listing.what) || "It is something else.", 300)),
        el("div", { class: "row" }, button("Up", { onPress: () => open(parentOf(folder)) }))));
      return root;
    }

    const rows = el("section", { class: "panel rows" });
    if (!entries.length) rows.append(el("p", { class: "dim" }, "This folder is empty."));
    for (const entry of entries) {
      const dir = entry.kind === "folder";
      const text = String(entry.name || "");
      const shown = cut(dir ? `${text}/` : text, 80);
      const readable = dir || entry.kind === "file";
      let first;
      if (!readable) first = el("strong", {}, shown);
      else if (!dir && text === fileName) first = el("strong", {}, shown);
      else first = el("button", { class: "l", type: "button", onclick: () => (dir ? open(join(folder, text)) : choose(text)) }, shown);
      const small = entry.leads_to ? el("small", {}, `leads to ${cut(entry.leads_to, 120)}`) : null;
      rows.append(el("div", { class: "r fl" },
        el("div", { style: "overflow-wrap:anywhere" }, first, small),
        el("span", { class: "dim" }, dir || entry.size === undefined ? "" : sizeOf(entry.size)),
        el("span", { class: "dim end" }, stamp(entry.mtime))));
    }
    if (data.listing.more) {
      const left = Number(data.listing.more.left) || 0;
      rows.append(el("p", { class: "dim" }, `${left ? `${left}${data.listing.more.at_least ? " or more" : ""} more names are` : "More names are"} not shown here.`));
    }

    if (!fileName) {
      root.append(rows);
    } else {
      const side = el("div", { class: "col", style: "width:100%" });
      const share = async () => {
        const path = join(folder, fileName);
        // Quoted, so that a name has a clear end and no line breaks.
        const sentence = `Look at ${JSON.stringify(path)} in ${data.container || "this container"}.`;
        let taken = false;
        try {
          taken = Boolean(toAgent && (await toAgent(sentence)));
        } catch {
          taken = false;
        }
        said = taken ? "It is in the chat." : "Your host did not take it. Copy the path and paste it into the chat.";
        readAgain();
      };
      side.append(el("div", { class: "row" },
        el("h2", { class: "m", style: "overflow-wrap:anywhere" }, cut(fileName, 80)),
        el("span", { class: "sp" }),
        toAgent ? button("Give to the agent", { onPress: share }) : null,
        !toAgent || said.startsWith("Your host") ? copyForAgent(() => join(folder, fileName)) : null));
      if (said) side.append(el("p", { class: "dim", role: "status" }, said));
      if (data.problem) {
        side.append(panel("It cannot be shown", { tone: "wrong" }, el("p", {}, cut(data.problem, 300))));
      } else if (data.file && typeof data.file.text === "string") {
        const lines = data.file.text.split("\n");
        if (lines[lines.length - 1] === "") lines.pop();
        const code = el("pre", { class: "code", tabindex: "0", "aria-label": `The text of ${cut(fileName, 60)}` },
          ...lines.map((line) => el("span", { class: "ln" }, cut(line, 400))));
        if (!lines.length) code.append(el("span", { class: "ln dim" }, "The file is empty."));
        side.append(code);
        const nav = el("div", { class: "row" });
        if (from > 1) nav.append(button("Earlier lines", { onPress: () => { from = Math.max(1, from - WINDOW); readAgain(); } }));
        if (data.file.more && data.file.more.from_line) {
          nav.append(el("span", { class: "dim" }, `Lines ${from} to ${from + lines.length - 1}. The rest is not shown.`),
            button("Later lines", { onPress: () => { from = data.file.more.from_line; readAgain(); } }));
        }
        if (nav.childNodes.length) side.append(nav);
      } else if (data.file) {
        side.append(panel("This is not a text file", {}, el("p", {}, cut(data.file.binary ? `It holds more than text (${bytes(data.file.size)}), so it is not shown here.` : data.file.leads_to ? `It is a link that leads to ${data.file.leads_to}.` : data.file.what || "It is something else, so it is not shown here.", 300))));
      }
      root.append(el("div", { class: "wide files" }, rows, side));
    }
    root.append(el("p", { class: "dim" }, `To look at, not to change.${folder.startsWith("/work")
      ? " /work is a folder of your computer, because the container was started with it." : ""}`));
    return root;
  },

  leave() {},
  forget() {
    folder = "";
    fileName = "";
    from = 1;
    started = null;
    said = "";
  },
};
