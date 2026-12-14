// The page before a change: title, what happens, the command, and two buttons.
// Its shape is BeforePage's in tools/gui/kit.

import { el } from "./dom.js";
import { button, copyForAgent, facts, panel } from "./panel.js";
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

// ---- the host's question takes this page's place ---------------------------------
//
// Where the host asks the person (shell `says.hostAsks`), a page starts the
// change at once and this one element says what is going on: that the answer is
// awaited above or beside the page, that nothing was changed after a no, or, in
// a host that cannot show the question, the sentence for the agent. Every page
// puts `notice()` first in its column; it is one element, so a state survives a
// page that is drawn again.

const box = el("div", { class: "stack", role: "status", "aria-live": "polite" });
box.hidden = true;
let hiding = [];

const restore = () => {
  for (const node of hiding) node.hidden = false;
  hiding = [];
};

export const notice = () => box;

export function clearNotice() {
  restore();
  box.replaceChildren();
  box.hidden = true;
}

function put(...children) {
  restore();
  box.replaceChildren(...children);
  box.hidden = false;
}

// The question is open. Nothing has started.
export function waitingForAnswer() {
  put(
    panel("Waiting for your answer", { tone: "open" },
      el("p", {}, "Your chat is asking you. Look above or beside this page. Nothing has started yet.")),
  );
}

// The person said no.
export function nothingChanged() {
  put(
    panel("Nothing was changed", {},
      el("p", {}, "You said no. The page is as it was."),
      el("div", { class: "row" }, button("Close", { onPress: clearNotice }))),
  );
}

// A change that did not start, and why.
export function notStarted(text, title = "Nothing was started") {
  put(
    panel(title, { tone: "wrong" },
      el("p", {}, text),
      el("div", { class: "row" }, button("Close", { onPress: clearNotice }))),
  );
}

// The host cannot show the question, so the page may not change anything
// alone: the sentence goes to the agent, which the host's own prompt checks.
// `title` is "Install python?", `sentence` is the server's fixed words, `send`
// gives it to the chat and answers whether the host took it.
export function askTheAgent({ title, sentence, sent, send }) {
  const parent = box.parentNode;
  restore();
  if (parent) {
    hiding = Array.from(parent.children).filter((node) => node !== box && !node.hidden);
    for (const node of hiding) node.hidden = true;
  }
  const said = el("p", { class: "dim", role: "status" });
  if (sent) said.textContent = "It is in the chat. Your app asks you before it starts.";
  const row = el("div", { class: "row" });
  if (send && !sent) {
    row.append(button("Put it in the chat", {
      main: true,
      onPress: async () => {
        let taken = false;
        try {
          taken = Boolean(await send(sentence));
        } catch {
          taken = false;
        }
        said.textContent = taken
          ? "It is in the chat. Your app asks you before it starts."
          : "Your host did not take it. Copy it and paste it into the chat.";
      },
    }));
  }
  row.append(copyForAgent(() => sentence), button("Back", { onPress: clearNotice }));
  box.replaceChildren(
    el("h1", { tabindex: "-1" }, title),
    panel("This page may not do it alone", { tone: "open" },
      el("p", {}, "Your app cannot show a question of this server, so nobody could say whether it was you who pressed the button. Nothing was changed."),
      el("p", {}, "Ask the agent instead. Your app will ask you before it starts."),
      el("pre", { class: "code", tabindex: "0" }, el("span", { class: "ln" }, sentence)),
      row,
      said),
  );
  box.hidden = false;
  const heading = box.querySelector("h1");
  if (heading) setTimeout(() => heading.focus({ preventScroll: true }), 0);
}
