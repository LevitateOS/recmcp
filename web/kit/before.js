// The page before a change: title, what happens, the command, and two buttons.
// Its shape is BeforePage's in tools/gui/kit.

import { el } from "./dom.js";
import { button, facts, panel } from "./panel.js";
import { typed } from "./shell.js";

export function before({ title, happens, command, go, onGo, onCancel } = {}) {
  const page = document.createDocumentFragment();
  const heading = el("h1", { tabindex: "-1" }, title || "");
  // The press that brought the question is gone; the question's own heading
  // takes the focus once the page holds it, and the screen reader reads it.
  setTimeout(() => {
    const kept = document.activeElement;
    if (heading.isConnected && (!kept || kept === document.body || !kept.isConnected)) heading.focus({ preventScroll: true });
  }, 0);

  page.append(
    el(
      "div",
      { class: "hd" },
      el(
        "div",
        {},
        heading,
        el("p", {}, "Nothing has started. This is what will happen if you go on."),
      ),
    ),
  );

  const lines = happens === null || happens === undefined ? [] : Array.isArray(happens) ? happens : [happens];
  const sentences = lines.filter(Boolean);
  if (sentences.length) {
    page.append(
      panel("What happens", {}, el("ul", { class: "say" }, ...sentences.map((line) => el("li", {}, line)))),
    );
  }

  if (command) {
    const text = Array.isArray(command) ? command.join(" ") : String(command);
    page.append(panel("The command that runs", {}, facts([["Command", el("span", { class: "m" }, typed(text))]])));
  }

  page.append(
    el(
      "div",
      { class: "row foot" },
      button("Cancel", { onPress: onCancel }),
      button(go || "Go on", { main: true, onPress: onGo }),
    ),
  );

  return page;
}
