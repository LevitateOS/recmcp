// A new image from this container: the Containerfile, the command that builds
// it, and what it leaves out. recmcp writes the text; the engine is the
// person's.

import { ask, hello } from "../api.js";
import { el } from "../kit/dom.js";
import { go } from "../kit/frame.js";
import { button, copyForAgent, head, panel, stack } from "../kit/panel.js";
import { notice } from "../kit/before.js";
import { toAgent } from "../kit/shell.js";
import { cut, quiet } from "../kit/words.js";

// What became of the sentence for the agent: "", "taken" or "refused".
let said = "";

// A comment is dim; everything else is as written.
function codeLine(text) {
  const at = text.indexOf("#");
  if (at < 0) return el("span", { class: "ln" }, text);
  return el("span", { class: "ln" }, text.slice(0, at), el("i", {}, text.slice(at)));
}

export const page = {
  path: "/image",

  async read(params) {
    const options = { auto: params && params.auto };
    const file = await ask("image.containerfile", {}, options);
    const about = await quiet(ask("container.about", {}, options));
    const me = await quiet(hello());
    return { file, work: Boolean(about && about.folders && about.folders.work), container: (me && me.container) || "" };
  },

  draw(data) {
    const file = data.file || {};
    const text = String(file.text || "");
    const root = stack(notice());
    root.append(head("A new image from this container", "So that others, or a server, get the same software without installing it again."));

    const code = el("pre", { class: "code", tabindex: "0", "aria-label": "Containerfile" },
      ...text.split("\n").filter((line, index, all) => line !== "" || index < all.length - 1).map((line) => codeLine(cut(line, 300))));
    const row = el("div", { class: "row" }, copyForAgent(() => text, "Copy"));
    row.firstChild.classList.add("p");
    // A page may not write files. The agent may, and the person is asked then.
    const sentence = `Write the Containerfile to /work/Containerfile in ${data.container || "this container"}.`;
    if (data.work) {
      row.append(button("Write to /work/Containerfile", {
        onPress: async () => {
          said = (await toAgent(sentence)) ? "taken" : "refused";
          go("/image");
        },
      }));
    }
    const first = panel("Containerfile", {}, code, row);
    if (said === "taken") {
      first.append(el("p", { role: "status" }, "It is in the chat. The agent writes the file, and you are asked first."));
    } else if (said === "refused") {
      first.append(
        el("p", { role: "status" }, "Your chat window did not take it. Copy this and paste it into the chat:"),
        el("pre", { class: "code", tabindex: "0" }, el("span", { class: "ln" }, sentence)),
        el("div", { class: "row" }, copyForAgent(() => sentence)));
    }
    root.append(first);

    if (file.build_command) {
      root.append(panel("Build it on your computer", {},
        el("pre", { class: "code", tabindex: "0" }, el("span", { class: "ln" }, cut(file.build_command, 300))),
        el("p", { class: "dim" }, "recmcp cannot build images: that needs the engine, and the engine is yours.")));
    }

    const left = [];
    for (const one of file.left_out || []) {
      left.push(el("li", {}, `${cut(one.name, 60)}${one.why ? `, because ${cut(one.why, 200)}` : ""}.`));
    }
    for (const one of file.unproven || []) left.push(el("li", {}, cut(typeof one === "string" ? one : one.text || "", 300)));
    root.append(panel("What this leaves out", {}, el("ul", { class: "say" }, ...left)));
    return root;
  },

  leave() {},
  forget() {
    said = "";
  },
};
