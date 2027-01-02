// Any run, drawn from its events: plan, progress, Stop, output and result.
// The events are the ones of tools/gui/kit/run.h and run.cpp: `recipe`'s
// machine events, and the numbered `step`/`progress`/`done` of other commands.

import { el } from "./dom.js";
import { button, copyForAgent, facts, panel, problem } from "./panel.js";
import { percentOf, plan, sequence, stepWords } from "./steps.js";
import { flash, go, setStatus } from "./frame.js";
import { INTERNAL_NOTE, afterRun, ownBack, ownResult, ownSpeaker, runAbout, says, toAgent, wentWhere } from "./shell.js";
import { askTheAgent, clearNotice, notStarted, nothingChanged, waitingForAnswer } from "./before.js";
import { cap, eventLine, isInternal, list as namesList, plain, refusalText, unqualified } from "./words.js";
import * as api from "../api.js";

const CANONICAL = ["download", "build", "install", "cleanup"];
const DIAGNOSTICS = /diagnostics:\s+(\/\S.*?)\s*$/;
// The page keeps this many lines of the output; the server has them all.
const MAX_LINES = 5000;
const MAX_COPY = 2000;
// After a break the page asks again after 1, 2, 5 and then every 10 seconds.
const RETRY_MS = [1000, 2000, 5000, 10000];

const STATE_OF = {
  running: "run",
  done: "done",
  already: "done",
  none: "skip",
  skipped: "skip",
  failed: "fail",
};

// The runs this page follows now. `leave()` ends them all at once.
let live = [];

// A follow (or a timer) that the page ends when it goes away.
export function track(abort) {
  live.push(abort);
}

// The page that drew runs is going: end every follow and every timer.
export function leave() {
  for (const abort of live) abort.abort();
  live = [];
}

// Start a change and go to its run. True once it started; otherwise the
// reason is said, in the status line, or where the host asks the person, on
// the page. `about` is the question's title for a host that cannot ask
// ("Install python?").
export async function startRun(op, args, about) {
  // Clearing up and fetching lists ask nobody; the rest does, and so
  // does clearing up after one program, whose recipe may do something then.
  const hostAsks = says.hostAsks;
  const asks = hostAsks && (!/^recipe\.(cleanup|cleanup-logs|refresh)$/.test(op) || Boolean(args && args.name));
  if (asks) waitingForAnswer();
  try {
    const answer = await api.change(op, args);
    if (answer && answer.run) {
      if (hostAsks) clearNotice();
      go(`/run/${answer.run}`);
      return true;
    }
    if (hostAsks) {
      if (answer && (answer.declined || answer.answer === "no")) nothingChanged();
      else notStarted("The change did not start.");
    }
    return false;
  } catch (failure) {
    if (!hostAsks) {
      flash(refusalText(failure));
      return false;
    }
    if (failure && (failure.kind === "declined" || failure.kind === "cancelled")) nothingChanged();
    else if (failure && failure.kind === "ask-agent") {
      askTheAgent({ title: about || "Ask the agent", sentence: refusalText(failure), sent: failure.sent === true, send: toAgent });
    } else notStarted(refusalText(failure), failure && failure.title);
    return false;
  }
}

// Where "Back" goes from a run of this operation, and who spoke of its failure.
const BACK = [
  ["recipe.source-", "/sources"],
  ["recipe.refresh", "/sources"],
  ["recipe.cleanup", "/storage"],
  ["recipe.remove-image", "/storage"],
];

export function backOf(op) {
  const text = String(op || "");
  const found = BACK.find(([prefix]) => text.startsWith(prefix));
  return found ? found[1] : ownBack(text) || "/installed";
}

const speaker = (op) => ownSpeaker(String(op || "")) || "Recipe";

// A program that draws some of its own runs itself says so when it loads:
// `draws(op)` picks them, `draw(id, record)` gives the page.
const drawers = [];

export function drawOwn(draws, draw) {
  drawers.push({ draws, draw });
}

// Who draws the runs of this operation, or undefined: then it is `runView`.
export const drawerOf = (op) => drawers.find((one) => one.draws(String(op || "")))?.draw;

// What each operation of Recipe's answer is called when it went well or not.
const WORDS = {
  install: { done: "installed", not: "did not install", count: "Installed", all: "Everything is installed", current: "already installed" },
  update: { done: "updated", not: "did not update", count: "Updated", all: "Everything that could be updated is updated", current: "already up to date" },
  remove: { done: "removed", not: "did not remove", count: "Removed", all: "Everything is removed", current: "already removed" },
};

// runView("r-a,r-b", {records}): one block per run, on one page. `records` is
// what /api/runs said (run.json of each). With several runs there is one Stop
// for all of them that still go.
export function runView(ids, { records = [] } = {}) {
  leave();
  const list = (Array.isArray(ids) ? ids : String(ids ?? "").split(","))
    .map((id) => String(id).trim())
    .filter(Boolean);
  const page = document.createDocumentFragment();
  if (!list.length) {
    page.append(panel("There is no run to show", { tone: "wrong" }, el("p", {}, "Start a change, or open one from the page it belongs to.")));
    return page;
  }
  const several = list.length > 1;
  const group = several ? { controls: [], repaint: () => {} } : null;
  const turn = turns(FOLLOWS);
  const blocks = list.map((id) => drawRun(id, { record: records.find((run) => run && run.id === id) || null, several, group, turn }));
  if (several) page.append(groupBar(group, list.length));
  for (const block of blocks) page.append(block);
  return page;
}

// A browser opens about six connections to one server, and Stop and every
// other page need one too: so many runs are followed at once.
const FOLLOWS = 4;

// `turn(work)` runs `work` when fewer than `count` others run.
function turns(count) {
  let free = count;
  const waiting = [];
  return async (work) => {
    if (free > 0) free -= 1;
    else await new Promise((resolve) => waiting.push(resolve));
    try {
      return await work();
    } finally {
      const next = waiting.shift();
      if (next) next();
      else free += 1;
    }
  };
}

// One Stop for the page: it stops every run that still goes.
function groupBar(group, count) {
  const stopButton = button("Stop");
  const note = el("span", { class: "dim" });
  const box = el("div", { class: "side" }, stopButton, note);
  let stopping = false;
  let problemText = "";
  group.repaint = () => {
    const going = group.controls.filter((one) => one.going());
    box.hidden = going.length === 0;
    const blocked = going.length > 0 && going.every((one) => !one.stoppable());
    stopButton.disabled = stopping || blocked;
    stopButton.textContent = stopping ? "Stopping…" : "Stop";
    if (stopping) note.textContent = "They stop after the current step. What is already fetched and built is kept.";
    else if (problemText) note.textContent = problemText;
    else if (blocked) note.textContent = "A part that is under way cannot be stopped once begun.";
    else note.textContent = "Stopping keeps what is already fetched and built.";
  };
  stopButton.addEventListener("click", async () => {
    if (stopping) return;
    stopping = true;
    problemText = "";
    group.repaint();
    try {
      // One that ended meanwhile, or cannot be stopped, leaves none of the
      // others going. A password that was turned down is not asked for again.
      let first = null;
      for (const one of group.controls.filter((each) => each.going())) {
        try {
          await one.stop();
        } catch (failure) {
          if (failure && failure.kind === "cancelled") throw failure;
          first = first || failure;
        }
      }
      if (first) throw first;
    } catch (failure) {
      stopping = false;
      problemText =
        failure && failure.kind === "cancelled" ? "The runs were not told to stop." : failure?.text || "They could not be stopped.";
    }
    group.repaint();
  });
  const bar = el(
    "div",
    { class: "row", style: "gap:16px;justify-content:space-between" },
    el("div", {}, el("h1", {}, `${count} changes at once`), el("p", { class: "dim" }, "They run side by side. Stop ends all of them that still go.")),
    box,
  );
  group.repaint();
  return bar;
}

function letter(text) {
  const first = String(text || "?").trim().charAt(0);
  return first ? first.toUpperCase() : "?";
}

function drawRun(id, { record, several, group, turn }) {
  const block = el("section", { class: "runblock" });
  const abort = new AbortController();
  track(abort);
  const state = {
    programs: [],
    sequence: [],
    progress: null,
    note: "",
    lines: [],
    dropped: 0,
    lastN: -1,
    failure: {},
    log: "",
    end: null,
    stopAsked: false,
    stopProblem: "",
    stoppable: true,
    stopPart: "",
    stopSeconds: 0,
    done: false,
    planned: false,
  };

  const words = unqualified((record && (record.title || record.op)) || id);
  const tile = el("span", { class: "tile", "aria-hidden": "true" }, letter(words));
  const heading = el(several ? "h2" : "h1", {}, words);
  const command = el("p", { class: "m dim" }, (record && record.command) || "");
  command.hidden = !(record && record.command) || !says.commandInHead;
  const about = runAbout(record);

  const stopButton = button("Stop");
  const stopNote = el("span", { class: "dim" });
  const stopBox = el("div", { class: "side" }, stopButton, stopNote);
  stopBox.hidden = true;

  const head = el(
    "div",
    { class: "row", style: "gap:16px" },
    tile,
    el("div", { style: "flex:1 1 300px;min-width:0" }, heading, about ? el("p", { class: "dim" }, about) : null, command),
    stopBox,
  );
  block.append(head);

  // Said while the connection to the server is broken and the page asks again.
  const connection = el("p", { class: "dim", role: "status" });
  connection.hidden = true;
  block.append(connection);

  const planBox = el("div");
  planBox.hidden = true;
  const stepsBox = el("div", { class: "steps" });
  stepsBox.hidden = true;
  const barEl = el("div", { class: "bar", role: "img", "aria-label": "Progress: 0%" }, el("i", { style: "width:0%" }));
  barEl.hidden = true;
  const note = el("p", { class: "dim" });
  note.hidden = true;
  // Said when a running step goes quiet (a slow disk, a long build): the run
  // goes on, and the page says so, and for how long it has heard nothing.
  const quiet = el("p", { class: "dim" });
  quiet.hidden = true;
  const progressPanel = panel(null, {}, planBox, stepsBox, barEl, note, quiet);
  // The result comes first, as Failed.html has it: a finished run says how it
  // went before it shows the lines that led there.
  const result = el("div", { class: "result" });
  block.append(result, progressPanel);

  const out = el("pre", { class: "code out", tabindex: "0", "aria-label": "Output" });
  // Where the head has no room for the command, it is the first line here.
  if (command.hidden && record && record.command) out.append(el("span", { class: "ln dim" }, `$ ${record.command}`));
  const earlier = el("p", { class: "dim" });
  earlier.hidden = true;
  const outHead = el("div", { class: "row" }, el("h2", {}, "Output"), el("span", { class: "sp" }), copyForAgent(() => agentText()));
  const outBox = el("div", { style: "display:flex;flex-direction:column;gap:8px;min-width:0" }, outHead, earlier, out);
  block.append(outBox);

  // ---- the plan and its bar ------------------------------------------------

  let scheduled = 0;
  function refresh() {
    if (scheduled) return;
    const run = () => {
      scheduled = 0;
      if (state.programs.length) {
        planBox.hidden = false;
        planBox.replaceChildren(plan(state.programs));
      }
      if (state.sequence.length) {
        stepsBox.hidden = false;
        stepsBox.replaceChildren(sequence(state.sequence));
      }
      const hasProgress = state.planned || state.progress !== null;
      const failed = state.done && !(state.end && state.end.code === 0);
      barEl.hidden = !hasProgress || failed;
      if (hasProgress) setBar(progressPart());
      note.textContent = state.note;
      note.hidden = !state.note;
      progressPanel.hidden = !(state.programs.length || state.sequence.length || hasProgress || state.note);
      paintStop();
      if (!several && !state.done && state.programs.length > 1) {
        const at = state.programs.findIndex((program) => program.steps.some((one) => one.state === "run"));
        const touched = state.programs.filter((program) => program.steps.some((one) => one.state !== "wait")).length;
        const n = at >= 0 ? at + 1 : Math.max(1, touched);
        setStatus(`${words.split(" ")[0]} ${unqualified(state.programs[n - 1].name)}, program ${n} of ${state.programs.length}`);
      }
    };
    if (typeof requestAnimationFrame === "function") scheduled = requestAnimationFrame(run);
    else run();
  }

  function progressPart() {
    if (state.progress && state.progress.total > 0) {
      return state.progress.done / state.progress.total;
    }
    const steps = state.programs.flatMap((program) => program.steps);
    const counted = steps.length ? steps : state.sequence;
    if (!counted.length) return 0;
    const finished = counted.filter((step) => step.state === "done" || step.state === "skip").length;
    return finished / counted.length;
  }

  function setBar(part) {
    const percent = percentOf(part);
    const inner = barEl.querySelector("i");
    if (inner) inner.style.width = `${percent}%`;
    barEl.setAttribute("aria-label", `Progress: ${percent}%`);
  }

  // ---- Stop ----------------------------------------------------------------

  function going() {
    return state.end === null && !state.done && !(record && record.end);
  }

  function paintStop() {
    // With several runs the page has one Stop of its own.
    stopBox.hidden = Boolean(group) || !going() || (record && record.stoppable === false);
    stopButton.textContent = state.stopAsked ? "Stopping…" : "Stop";
    stopButton.disabled = state.stopAsked || !state.stoppable || state.done;
    if (state.stopAsked) {
      stopNote.textContent = "It stops after the current step. What is already fetched and built is kept.";
    } else if (state.stopProblem) {
      stopNote.textContent = state.stopProblem;
    } else if (!state.stoppable) {
      const part = stepWords(state.stopPart);
      const seconds = state.stopSeconds > 0 ? ` It takes up to ${state.stopSeconds} s.` : "";
      stopNote.textContent = `${part || "This step"} cannot be stopped once begun.${seconds}`;
    } else {
      stopNote.textContent = "Stopping keeps what is already fetched and built.";
    }
    if (group) group.repaint();
  }

  async function askStop() {
    if (state.stopAsked || !going()) return;
    state.stopAsked = true;
    state.stopProblem = "";
    refresh();
    // Asked is enough for what waits on this run, also when it ended first.
    window.dispatchEvent(new CustomEvent("run-stop", { detail: { id } }));
    try {
      await api.stop(id);
    } catch (failure) {
      state.stopAsked = false;
      state.stopProblem =
        failure && failure.kind === "cancelled" ? "The run was not told to stop." : failure?.text || "It could not be stopped.";
      refresh();
      throw failure;
    }
  }

  stopButton.addEventListener("click", () => {
    askStop().catch(() => {});
  });

  if (group) {
    group.controls.push({
      going,
      stoppable: () => state.stoppable && !(record && record.stoppable === false),
      stop: askStop,
    });
  }

  // ---- the events ----------------------------------------------------------

  function programFor(name) {
    const key = String(name || "");
    let program = state.programs.find((one) => one.name === key);
    if (!program) {
      program = {
        name: key,
        steps: CANONICAL.map((step, index) => ({ key: step, label: stepWords(step), state: "wait", number: index + 1 })),
      };
      state.programs.push(program);
    }
    return program;
  }

  function addPlan(event) {
    state.planned = true;
    if (Array.isArray(event.recipes)) {
      // Several plans arrive: one with every name, then one for each recipe.
      // Each adds to the programs and takes none away.
      for (const recipe of event.recipes) {
        if (isInternal(recipe.name)) continue;
        const program = programFor(recipe.name);
        if (Array.isArray(recipe.steps)) {
          for (const step of program.steps) {
            if (!recipe.steps.includes(step.key)) step.state = "skip";
          }
        }
      }
    } else if (event.recipe && !isInternal(event.recipe)) {
      const program = programFor(event.recipe);
      if (Array.isArray(event.steps)) {
        for (const step of program.steps) {
          if (!event.steps.includes(step.key)) step.state = "skip";
        }
      }
    }
  }

  function addStep(event) {
    // A numbered step: {n, of, text}
    if (typeof event.n === "number" && event.text !== undefined) {
      if (state.sequence.length) state.sequence[state.sequence.length - 1].state = "done";
      state.sequence.push({ text: String(event.text || ""), state: "run", number: event.n });
      state.note = String(event.text || "");
      return;
    }
    if (!event.recipe) return;
    // A package of Recipe's own: the note says what it does, no row does.
    if (isInternal(event.recipe)) {
      if (event.status === "running") state.note = INTERNAL_NOTE;
      return;
    }
    const program = programFor(event.recipe);
    let step = program.steps.find((one) => one.key === event.step);
    if (!step) {
      step = { key: event.step, label: stepWords(event.step), state: "wait", number: program.steps.length + 1 };
      program.steps.push(step);
    }
    step.state = STATE_OF[event.status] || "wait";
    if (step.state === "run" && event.msg) state.note = String(event.msg);
    if (step.state === "fail") {
      // run.cpp: a failed step names the program and the step.
      state.failure.recipe = event.recipe;
      state.failure.step = event.step;
      if (event.msg && !state.failure.reason) state.failure.reason = String(event.msg);
    }
  }

  function addProgress(event) {
    const done = Number(event.done) || 0;
    const total = Number(event.total) || 0;
    state.progress = total > 0 ? { done, total } : null;
    if (event.what) state.note = String(event.what);
  }

  function addFetch(event) {
    const done = Number(event.bytes) || 0;
    const total = Number(event.total) || 0;
    if (total > 0) state.progress = { done, total };
    state.note = `Fetching ${event.source || "a file"}`;
  }

  // The last word on a failure. What an earlier event said of the program and
  // the step stays where this one names none (run.cpp).
  function addFailed(event) {
    // The closing word of several programs names none ("2 of 3 were not
    // updated"): it does not replace what a program said of itself.
    const closing = "recipe" in event && !event.recipe;
    for (const [key, value] of Object.entries(event)) {
      if (key === "event") continue;
      if (closing && state.failure.reason && key === "reason") continue;
      if (value !== null || !(key in state.failure)) state.failure[key] = value;
    }
    normaliseFailure();
  }

  // Recipe's failures say `reason`, others `message` or `error`: the page
  // reads one word for it.
  function normaliseFailure() {
    const failure = state.failure;
    if (!failure.reason) {
      const said = failure.message || failure.error;
      if (said) failure.reason = String(said);
    }
  }

  function onEvent(event) {
    // An error of its own: one object with a class, a code and a message.
    if (!("event" in event) && "message" in event) {
      state.failure = { ...event, reason: event.message };
      return;
    }
    switch (event.event) {
      case "plan":
        addPlan(event);
        break;
      case "step":
        addStep(event);
        break;
      case "progress":
        addProgress(event);
        break;
      case "fetch":
        addFetch(event);
        break;
      case "stoppable":
        state.stoppable = event.value !== false;
        state.stopPart = typeof event.part === "string" ? event.part : "";
        state.stopSeconds = Number(event.seconds) || 0;
        break;
      case "note":
        state.note = String(event.text || "");
        break;
      case "not_connected":
        addLine(`${event.package} brings ${event.path}, which has no effect here: ${event.why}.`);
        break;
      case "done":
        // The command's last word, not the process's: Stop stays until the run
        // itself ends, and the result is the run's own answer.
        break;
      case "failed":
        addFailed(event);
        break;
      default:
        // An event this page does not know: it says nothing rather than guess.
        return;
    }
    refresh();
  }

  function onLine(line) {
    heardAt = Date.now();
    // A line is seen once: a follow that starts again asks for the next number,
    // and one it has already seen is not drawn twice.
    if (typeof line.n === "number") {
      if (line.n <= state.lastN) return;
      state.lastN = line.n;
    }
    try {
      if (line.event && typeof line.event === "object") onEvent(plain(line.event));
      else if (typeof line.text === "string") addLine(line.text);
    } catch {
      // An event this page cannot read says nothing rather than break the run.
    }
  }

  // ---- the output ----------------------------------------------------------

  let waiting = [];
  let flushing = 0;

  function addLine(text) {
    const line = plain(String(text ?? ""));
    if (!line.trim()) return;
    // What a command line prints is text, however it looks: Recipe's messages
    // that it passes on are shown as they are.
    if (!(record && record.op === "command.run")) {
      // A change may pass Recipe's events and its own error on as JSON lines:
      // they are read as events, not shown (its error is said once, by the
      // failure).
      const object = eventLine(line);
      if (object) {
        onEvent(object);
        return;
      }
      // recipe says what went wrong in a plain `Error:` line, and where its log is.
      if (line.startsWith("Error:") && !state.failure.reason) state.failure.reason = line.slice(6).trim();
      const logged = DIAGNOSTICS.exec(line);
      if (logged) state.log = logged[1];
    }
    state.lines.push(line);
    waiting.push(line);
    if (!flushing) flushing = requestAnimationFrame(flush);
  }

  // The new lines go in together, and the scroll is measured once.
  function flush() {
    if (flushing) cancelAnimationFrame(flushing);
    flushing = 0;
    if (!waiting.length) return;
    const atBottom = out.scrollTop + out.clientHeight >= out.scrollHeight - 16;
    const fragment = document.createDocumentFragment();
    for (const line of waiting) fragment.append(el("span", { class: "ln" }, line));
    waiting = [];
    out.append(fragment);
    const extra = out.childNodes.length - MAX_LINES;
    if (extra > 0) {
      for (let count = 0; count < extra; count += 1) out.firstChild.remove();
      state.dropped += extra;
      state.lines.splice(0, state.lines.length - MAX_LINES);
      earlier.textContent = `The first ${state.dropped.toLocaleString()} lines are not shown here. The server has them.`;
      earlier.hidden = false;
    }
    if (atBottom) out.scrollTop = out.scrollHeight;
  }

  function agentText() {
    const parts = [];
    if (record) {
      parts.push(`${unqualified(record.title) || record.op || record.id} (${record.id})`);
      if (record.command) parts.push(`$ ${record.command}`);
    } else {
      parts.push(`Run ${id}`);
    }
    if (state.lines.length) parts.push(state.lines.slice(-MAX_COPY).join("\n"));
    if (state.failure.reason) parts.push(String(state.failure.reason));
    if (state.end) parts.push(describeEnd(state.end));
    return parts.filter(Boolean).join("\n\n");
  }

  // ---- the end -------------------------------------------------------------

  function describeEnd(end) {
    if (typeof end.signal === "number") return `It was ended by signal ${end.signal}.`;
    if (typeof end.code === "number") return `It ended with exit code ${end.code}.`;
    return "It has no end.";
  }

  // Run::onFinished's rule: recipe's `cancelled` failure, the class `stopped`
  // of others, the code 143, recab's code 23, or a kill by signal 15.
  // Never because Stop was pressed alone: a run that failed on its own after
  // Stop shows what really happened.
  function wasStopped(end, answer, asked) {
    if (record && typeof record.state === "string") {
      return record.state === "stopped";
    }
    const failure = state.failure;
    return (
      end.code === 143 ||
      (end.code === 23 && String(record && record.op).startsWith("recab.")) ||
      end.signal === 15 ||
      (asked && typeof end.signal === "number") ||
      failure.category === "cancelled" ||
      failure.class === "stopped" ||
      failure.code === 23 ||
      Boolean(answer && answer.stopped === true)
    );
  }

  const programWords = (outcome) => String(outcome.name || outcome.recipe || "");
  const reasonEnd = (text) => String(text ?? "").trim().replace(/([^.!?])$/, "$1.");

  // One sentence for each program the command named in its answer
  // (`outcomes`): those that did not get done first.
  function outcomeLines(outcomes, w) {
    const failed = outcomes.filter((one) => one.ok === false && one.stopped !== true);
    const unreached = outcomes.filter((one) => one.ok === false && one.stopped === true);
    const kept = outcomes.filter((one) => one.ok === true && one.not_in_release === true);
    const done = outcomes.filter((one) => one.ok === true && one.changed !== false && one.not_in_release !== true);
    const current = outcomes.filter((one) => one.ok === true && one.changed === false && one.not_in_release !== true);
    const lines = [];
    for (const one of failed) {
      lines.push(el("p", {}, one.error ? `${programWords(one)} ${w.not}: ${reasonEnd(one.error)}` : `${programWords(one)} ${w.not}.`));
    }
    for (const one of unreached) lines.push(el("p", {}, `${programWords(one)} was not reached: the run was stopped.`));
    for (const one of kept) {
      lines.push(el("p", {}, `${programWords(one)} was not changed${one.reason ? `: ${reasonEnd(one.reason)}` : "."}`));
    }
    for (const one of done) {
      lines.push(
        el("p", {}, one.version ? `${programWords(one)} ${one.version} was ${w.done}.` : `${programWords(one)} was ${w.done}.`),
      );
    }
    if (current.length) lines.push(el("p", { class: "dim" }, `${cap(namesList(current.map(programWords)))} ${current.length === 1 ? "was" : "were"} ${w.current}.`));
    return lines;
  }

  function outcomesTitle(outcomes, w) {
    const total = outcomes.length;
    const ok = outcomes.filter((one) => one.ok === true).length;
    return ok === total ? w.all : `${w.count} ${ok} of ${total} programs`;
  }

  // The status line at the end: what became of the programs.
  function endStatus(end, ok) {
    const answer = end && typeof end.answer === "object" && end.answer ? plain(end.answer) : null;
    const outcomes = answer && Array.isArray(answer.outcomes) ? answer.outcomes.filter((one) => one && typeof one === "object") : [];
    const w = WORDS[(answer && answer.operation) || String(record && record.op).replace(/^recipe\./, "")];
    if (!w) return ok ? "Done" : "It did not finish";
    const good = outcomes.filter((one) => one.ok === true).length;
    if (outcomes.length > 1) return good === outcomes.length ? `${good} programs ${w.done}` : `${good} of ${outcomes.length} programs ${w.done}`;
    const name = unqualified((outcomes[0] && programWords(outcomes[0])) || (answer && answer.name) || words);
    return ok ? `${name} ${w.done}` : `${name} was not ${w.done}`;
  }

  function cutOff() {
    return panel(
      "This run was cut off",
      {},
      el("p", {}, "It has no end, for example because the machine lost power. How it ended is not known."),
    );
  }

  // The reason Recipe gave for a mismatch: its last sentence is the command that
  // installs the program anyway, which these pages do not offer.
  function mismatchReason(answer) {
    const message = answer && answer.failure && answer.failure.message;
    if (typeof message !== "string") return "";
    const anyway = message.indexOf(" To install it anyway:");
    return (anyway >= 0 ? message.slice(0, anyway) : message).trim();
  }

  function resultOf(end, asked) {
    const answer = end && typeof end.answer === "object" && end.answer ? plain(end.answer) : null;
    const outcomes = answer && Array.isArray(answer.outcomes) ? answer.outcomes.filter((one) => one && typeof one === "object") : [];
    const w = WORDS[(answer && answer.operation) || String(record && record.op).replace(/^recipe\./, "")] || WORDS.update;
    const code = end.code;
    const signal = end.signal;

    if (typeof code !== "number" && typeof signal !== "number") return cutOff();

    if (code === 0) {
      const body = [];
      let title = "Done";
      if (outcomes.length > 1) {
        title = outcomesTitle(outcomes, w);
        body.push(...outcomeLines(outcomes, w));
      } else {
        const one = outcomes[0];
        if (one && one.ok === true && one.not_in_release === true) {
          title = "Nothing to change";
          body.push(...outcomeLines(outcomes, w));
        } else {
          if (one && one.ok === true && one.changed === false) title = "Already up to date";
          const version = (one && one.version) || (answer && answer.version);
          const name = (one && programWords(one)) || (answer && answer.name) || "";
          if (version) body.push(el("p", {}, `${name} ${version}`.trim()));
        }
      }
      const where = wentWhere(answer);
      if (where) body.push(where);
      if (!body.length) body.push(el("p", {}, "The command finished."));
      body.push(el("div", { class: "row" }, el("a", { class: "b", href: `#${backOf(record && record.op)}` }, "Back")));
      return panel(title, { tone: "ready" }, ...body);
    }

    if (wasStopped(end, answer, asked)) {
      return panel(
        "Stopped",
        {},
        el("p", {}, "What was already fetched and built is kept. A stopped run is not a failed run."),
        ...outcomeLines(outcomes, w),
      );
    }

    // Everything was written and the run still failed (the rebuild of the
    // caches): say what was written, and why it did not finish.
    const written = outcomes.length > 0 && outcomes.every((one) => one.ok === true);
    if (written && state.failure.reason) {
      const caches = /caches/.test(String(state.failure.reason));
      return el(
        "div",
        { class: "stack" },
        panel(
          caches ? "Written, but the caches were not rebuilt" : "Written, but it did not finish",
          { tone: "wrong" },
          ...outcomeLines(outcomes, w),
          el("p", {}, String(state.failure.reason)),
          wentWhere(answer),
        ),
        failureActions(),
      );
    }

    if (outcomes.length > 1) {
      return el(
        "div",
        { class: "stack" },
        panel(outcomesTitle(outcomes, w), { tone: "wrong" }, ...outcomeLines(outcomes, w)),
        failureActions(),
      );
    }

    const own = ownResult({ code, op: record ? record.op : "", lines: state.lines, reason: state.failure.reason, failure: state.failure, record });
    if (own) return own;

    const failure = state.failure;
    const title = unqualified(record && record.title) || "The change";
    const issue = failure.step ? `${title} stopped in the ${stepWords(failure.step).toLowerCase()} step.` : `${title} did not finish.`;
    const rows = [];
    const reason = failure.reason || (outcomes[0] && outcomes[0].error) || mismatchReason(answer) || (answer && answer.error);
    const who = speaker(record && record.op);
    if (reason) rows.push([`${who} says`, String(reason)]);
    else rows.push(["It ended", describeEnd(end)]);
    if (failure.recipe) rows.push(["The program", String(failure.recipe)]);
    if (failure.step) rows.push(["The step", stepWords(failure.step)]);
    if (record && record.command) rows.push(["The command", el("span", { class: "m" }, record.command)]);
    if (state.log) rows.push(["The log", el("span", { class: "m" }, state.log)]);
    if (typeof code === "number") rows.push(["Exit code", String(code)]);

    return el(
      "div",
      { class: "stack" },
      panel("It did not finish", { tone: "wrong" }, el("p", {}, issue)),
      panel(null, {}, facts(rows)),
      failureActions(),
    );
  }

  // "Show the output", "Try again", "Back" and "Copy for agent", as Failed.html has them.
  function failureActions() {
    const row = el("div", { class: "row" });
    if (state.lines.length) {
      // A run that failed shows what failed first; the lines are one press away.
      outBox.hidden = true;
      const toggle = button("Show the output", {
        onPress: () => {
          outBox.hidden = !outBox.hidden;
          toggle.textContent = outBox.hidden ? "Show the output" : "Hide the output";
        },
      });
      row.append(toggle);
    }
    if (record && String(record.op).startsWith("recipe.") && record.args && typeof record.args === "object") {
      row.append(button("Try again", { main: true, onPress: () => startRun(record.op, record.args) }));
    }
    row.append(el("a", { class: "b", href: `#${backOf(record && record.op)}` }, "Back"), copyForAgent(() => agentText()));
    return row;
  }

  function finish(end) {
    const asked = state.stopAsked;
    const ok = end.code === 0;
    flush();
    state.end = end;
    state.done = true;
    clearInterval(quietTimer);
    quiet.hidden = true;
    state.note = "";
    state.stopAsked = false;
    // The last step's own event may not have come: the end says how it went.
    for (const program of state.programs) {
      for (const step of program.steps) {
        if (step.state === "run") step.state = ok ? "done" : "fail";
      }
      // A step never told of, with a later one told, was skipped.
      let last = -1;
      program.steps.forEach((step, index) => {
        if (step.state !== "wait") last = index;
      });
      program.steps.forEach((step, index) => {
        if (index < last && step.state === "wait") step.state = "skip";
      });
    }
    if (state.sequence.length && state.sequence[state.sequence.length - 1].state === "run") {
      state.sequence[state.sequence.length - 1].state = ok ? "done" : "fail";
    }
    refresh();
    result.replaceChildren(resultOf(end, asked));
    if (!several) setStatus(endStatus(end, ok));
    const more = afterRun(record, end);
    if (more) result.append(more);
    window.dispatchEvent(new CustomEvent("run-end", { detail: { id, end } }));
  }

  // ---- the run itself ------------------------------------------------------

  // Stop is there from the first moment, unless run.json says it cannot be.
  refresh();

  let heardAt = Date.now();
  // Until this run's turn to be followed: nothing is heard of it yet.
  let queued = false;
  const quietTimer = setInterval(() => {
    const seconds = Math.floor((Date.now() - heardAt) / 10000) * 10;
    if (queued || state.done || seconds < 20) {
      quiet.hidden = true;
      return;
    }
    const minutes = Math.floor(seconds / 60);
    const rest = seconds % 60;
    const length = minutes ? `${minutes} min${rest ? ` ${rest} s` : ""}` : `${seconds} s`;
    quiet.textContent = `Still running. Nothing new for ${length}.`;
    quiet.hidden = false;
  }, 1000);
  abort.signal.addEventListener("abort", () => clearInterval(quietTimer), { once: true });

  const sleep = (ms) =>
    new Promise((resolve) => {
      const timer = setTimeout(resolve, ms);
      abort.signal.addEventListener(
        "abort",
        () => {
          clearTimeout(timer);
          resolve();
        },
        { once: true },
      );
    });

  if (!several && record && !record.end) setStatus(words);

  // Follow the run. When the connection breaks, say so and follow again from
  // the next line number after 1, 2, 5, 10 seconds, until the server answers.
  // Only an end that has neither a code nor a signal means "cut off", and that
  // is the server's word, not the page's.
  async function followRun() {
    let attempt = 0;
    for (;;) {
      try {
        const end = await api.follow(id, state.lastN + 1, onLine, abort.signal, () => {
          connection.hidden = true;
        });
        return end;
      } catch (failure) {
        if (abort.signal.aborted || (failure && failure.name === "AbortError")) return null;
        // The frame shows the sign-in page by itself.
        if (failure && failure.kind === "signed-out") return null;
        const lost = failure && (failure.status === undefined || failure.status >= 500);
        if (!lost) throw failure;
        connection.textContent = "The connection to the server broke. This page follows the run again by itself.";
        connection.hidden = false;
        await sleep(RETRY_MS[Math.min(attempt, RETRY_MS.length - 1)]);
        attempt += 1;
      }
    }
  }

  // A run that has ended answers at once, so it waits for no other.
  const followed = record && record.end ? followRun() : waitThenFollow();

  function waitThenFollow() {
    queued = true;
    connection.textContent = "This run is shown once another one on this page has ended.";
    connection.hidden = false;
    return turn(() => {
      queued = false;
      connection.hidden = true;
      heardAt = Date.now();
      return followRun();
    });
  }

  followed
    .then((end) => {
      if (end && !abort.signal.aborted) finish(end);
    })
    .catch((failure) => {
      if (abort.signal.aborted) return;
      state.done = true;
      refresh();
      result.replaceChildren(
        failure && (failure.status === 404 || failure.status === 410)
          ? panel(
              "This run is not on the server any more",
              {},
              el("p", {}, "The server keeps the newest 50 runs. How this one ended is not known."),
            )
          : problem(failure),
      );
    });

  return block;
}
