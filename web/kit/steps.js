// Step marks, a plan of programs, a sequence, a progress bar.

import { el } from "./dom.js";

const LABELS = {
  wait: "Not started",
  run: "Running",
  done: "Done",
  skip: "Nothing to do",
  fail: "Failed",
};

const STATUS = {
  running: "run",
  done: "done",
  already: "done",
  none: "skip",
  skipped: "skip",
  failed: "fail",
};

const STEP_WORDS = {
  download: "Download",
  build: "Build",
  install: "Install",
  cleanup: "Clean up",
};

// "download" is the word of the design, not the command's.
export function stepWords(word) {
  const text = String(word ?? "");
  return STEP_WORDS[text.toLowerCase()] || text.charAt(0).toUpperCase() + text.slice(1);
}

function tick() {
  return el(
    "svg",
    { viewBox: "0 0 12 12", fill: "none", stroke: "currentColor", "stroke-width": "2", "aria-hidden": "true" },
    el("path", { d: "M2 6.5l2.6 2.6L10 3" }),
  );
}

function cross() {
  return el(
    "svg",
    { viewBox: "0 0 12 12", fill: "none", stroke: "currentColor", "stroke-width": "2", "aria-hidden": "true" },
    el("path", { d: "M2.5 2.5l7 7M9.5 2.5l-7 7" }),
  );
}

// state is "wait", "run", "done", "skip" or "fail".
export function mark(state, number) {
  const known = LABELS[state] ? state : "wait";
  const node = el("span", { class: `sm ${known}`, role: "img", "aria-label": LABELS[known] });
  if (known === "done") node.append(tick());
  else if (known === "fail") node.append(cross());
  else if (known === "skip") node.append("–");
  else node.append(String(number ?? ""));
  return node;
}

function normalize(step, index) {
  if (typeof step === "string") {
    return { label: stepWords(step), state: "wait", number: index + 1 };
  }
  if (Array.isArray(step)) {
    return { label: stepWords(step[0]), state: step[1] || "wait", number: step[2] ?? index + 1 };
  }
  const state = step.state || STATUS[step.status] || "wait";
  return {
    label: stepWords(step.label ?? step.name ?? step.text ?? step.step ?? ""),
    state,
    number: step.number ?? index + 1,
  };
}

// plan([{ name: "btop", steps: [{ label: "Download", state: "done" }, …] }])
// A plain string program and [label, state, number] steps are accepted too.
export function plan(programs) {
  const box = el("div", { class: "plan" });
  for (const program of programs || []) {
    if (program === null || program === undefined) continue;
    const name = typeof program === "string" ? program : program.name ?? "";
    const steps = Array.isArray(program) ? program : program.steps || [];
    const running = steps.some((step) => normalize(step, 0).state === "run");
    box.append(el("span", {}, running ? el("strong", {}, name) : String(name)));
    steps.forEach((step, index) => {
      const one = normalize(step, index);
      box.append(el("span", { class: "s" }, mark(one.state, one.number), el("span", {}, one.label)));
    });
  }
  return box;
}

// sequence([{ text: "Checking the download", state: "run", number: 2 }, …])
export function sequence(steps) {
  const list = el("ol", { class: "seq" });
  (steps || []).forEach((step, index) => {
    const one = normalize(step, index);
    list.append(el("li", {}, mark(one.state, one.number), el("span", {}, one.label)));
  });
  return list;
}

// bar(0.38); a number above 1 is read as a percentage.
export function bar(part, warn = false) {
  const percent = percentOf(part);
  return el("div", { class: warn ? "bar warn" : "bar", role: "img", "aria-label": `Progress: ${percent}%` }, el("i", { style: `width:${percent}%` }));
}

export function percentOf(part) {
  const value = Number(part);
  if (!Number.isFinite(value) || value <= 0) return 0;
  const percent = value <= 1 ? value * 100 : value;
  return Math.max(0, Math.min(100, Math.round(percent)));
}
