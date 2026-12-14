// Panels, facts, buttons and the words for a failure.

import { add, el } from "./dom.js";

// The column a page is stacked in.
export function stack(...children) {
  return el("div", { class: "stack" }, ...children);
}

// A page's top: its title, a line (or any element) under it, and its buttons.
export function head(title, detail, actions) {
  const left = el("div", {}, el("h1", {}, title));
  if (typeof detail === "string" && detail) left.append(el("p", {}, detail));
  else if (detail) left.append(detail);
  const node = el("div", { class: "hd" }, left);
  if (actions && actions.length) node.append(el("div", { class: "row" }, ...actions));
  return node;
}

// A sentence; `tone` is "dim" or "warn".
export function say(text, tone) {
  return el("p", tone ? { class: tone } : {}, ...(Array.isArray(text) ? text : [text]));
}

// A drop-down of [value, words] pairs.
export function select(options, value, onPick, label, grow = false) {
  const node = el(
    "select",
    { class: grow ? "f grow" : "f", "aria-label": label, onchange: () => onPick(node.value) },
    ...options.map(([key, words]) => el("option", { value: key }, words)),
  );
  node.value = value;
  return node;
}

// tone is "plain", "on", "open", "ready" or "wrong".
export function panel(title, { tone } = {}, ...children) {
  const node = el("section", { class: "panel" + (tone && tone !== "plain" ? ` ${tone}` : "") });
  if (title) add(node, typeof title === "string" ? el("h2", {}, title) : title);
  add(node, children);
  return node;
}

// facts([["Host", "basalt"], ["System", "EmberOS 1.0"]])
export function facts(rows) {
  const list = el("dl", { class: "facts" });
  for (const [name, value] of rows || []) {
    list.append(el("dt", {}, name), el("dd", {}, ...(Array.isArray(value) ? value : [value])));
  }
  return list;
}

// button("Update all", { main: true, off: false, onPress })
// A press that starts something returns a promise: the button is off from the
// press until the answer, so a second press starts nothing.
export function button(text, { main, off, onPress } = {}) {
  const node = el("button", { class: "b" + (main ? " p" : ""), type: "button" }, text);
  if (off) node.disabled = true;
  if (onPress) {
    node.addEventListener("click", async (event) => {
      if (node.disabled || node.getAttribute("aria-disabled") === "true") return;
      const result = onPress(event);
      if (!result || typeof result.then !== "function") return;
      // Waiting is said by aria-disabled, not disabled: a disabled button
      // drops the keyboard's place on the page.
      node.setAttribute("aria-disabled", "true");
      try {
        await result;
      } finally {
        node.removeAttribute("aria-disabled");
      }
    });
  }
  return node;
}

const TITLES = {
  "bad-password": "That password was not right",
  "not-allowed": "This account may not do that",
  "needs-admin": "Administrator access is needed",
  refused: "It was refused",
  cancelled: "Nothing was started",
  "signed-out": "Your session has ended",
  gone: "The server did not answer",
  "bad-request": "The request was not understood",
};

function textOf(error) {
  if (typeof error === "string") return error;
  if (!error || typeof error !== "object") return "";
  return typeof error.text === "string" ? error.text : typeof error.message === "string" ? error.message : "";
}

function agentText(error) {
  const lines = [];
  if (error && typeof error === "object") {
    if (error.kind) lines.push(`Kind: ${error.kind}`);
    const text = textOf(error);
    if (text) lines.push(`Text: ${text}`);
    if (error.command) lines.push(`Command: ${error.command}`);
    if (typeof error.code === "number") lines.push(`Exit code: ${error.code}`);
  } else {
    lines.push(String(error ?? ""));
  }
  return lines.join("\n");
}

// The problem panel of a page that failed, with "Try again".
export function problem(error, again) {
  const kind = error && typeof error === "object" ? error.kind : undefined;
  const own = error && typeof error === "object" && typeof error.title === "string" ? error.title : "";
  const title = own || TITLES[kind] || "That did not work";
  const tone = kind === "cancelled" ? "plain" : "wrong";
  const text = textOf(error);

  const children = [];
  if (kind !== "cancelled" && text && text !== title) children.push(el("p", {}, text));
  if (kind === "gone" && !own) {
    children.push(el("p", { class: "dim" }, "It may be restarting. Wait a moment, then try again."));
  }
  if (kind === "bad-password") {
    children.push(
      el(
        "p",
        { class: "dim" },
        "If your password has expired, or you use a second factor, it cannot be used here. Sign in over SSH to change it, then try here again.",
      ),
    );
  }
  if (error && typeof error === "object" && error.command) {
    children.push(el("p", { class: "m" }, error.command));
  }

  const foot = el("div", { class: "row" });
  if (kind !== "cancelled") foot.append(copyForAgent(() => agentText(error)));
  if (again) foot.append(button("Try again", { main: true, onPress: again }));
  if (foot.childNodes.length) children.push(foot);

  return panel(title, { tone }, ...children);
}

// "Copy for agent": copies text and does nothing else. The person pastes it
// into the agent of their own choice; these pages never contact one.
export function copyForAgent(textOf, label = "Copy for agent") {
  const node = button(label);
  let timer = 0;
  node.addEventListener("click", async () => {
    let text = "";
    try {
      text = String(textOf() ?? "");
    } catch {
      text = "";
    }
    try {
      await copyText(text);
      node.textContent = "Copied";
    } catch {
      node.textContent = "Could not copy";
    }
    clearTimeout(timer);
    timer = setTimeout(() => {
      if (node.isConnected) node.textContent = label;
    }, 2000);
  });
  return node;
}

async function copyText(text) {
  if (navigator.clipboard && navigator.clipboard.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return;
    } catch {
      // Not allowed in this frame: the older way below may be.
    }
  }
  const before = document.activeElement;
  const area = el("textarea", { style: "position:fixed;left:-2000px;top:0", "aria-hidden": "true" });
  area.value = text;
  document.body.append(area);
  area.select();
  try {
    if (!document.execCommand("copy")) throw new Error("copy was refused");
  } finally {
    area.remove();
    // Selecting took the keyboard's place on the page.
    if (before && before.focus) before.focus({ preventScroll: true });
  }
}
