// What a page asks, by calling tools through the host. Every failure is a
// Refusal. The exports and their shapes are the ones of recweb's api.js:
// ask, change, follow, stop, runs, hello and Refusal.
//
//   ask      page_read    {op, args}  the operation's own answer
//   change   page_change  {op, args}  {run}, or the refusal "ask-agent"
//   follow   page_read run.read, one call at a time, waiting up to 20 seconds
//   stop     stop_run
//   runs     page_read runs.list: the newest

import { HostError, callTool, sendMessage, updateContext } from "./host.js";

export class Refusal extends Error {
  constructor(kind, text, command, code, status) {
    text = typeof text === "string" ? text.replace(/\u001b\[[0-9;]*[A-Za-z]/g, "") : text;
    super(text || kind || "That did not work");
    this.name = "Refusal";
    this.kind = kind;
    this.text = text;
    this.command = command;
    this.code = code;
    // What the server's answer would have been over HTTP, as recweb's pages
    // read it: absent for a call that did not get through.
    this.status = status;
  }
}

const WAIT_SECS = 20;
// A call that waits for a question to the person may take this long.
const CHANGE_MS = 11 * 60 * 1000;
const FOLLOW_MS = (WAIT_SECS + 25) * 1000;

const STATUS = {
  "bad-request": 400,
  "bad-password": 401,
  "not-allowed": 403,
  "needs-admin": 403,
  gone: 410,
  refused: 409,
};

let known = { container: "" };

// What the page learned about this container from a tool's own result.
export function learn(facts) {
  known = { ...known, ...facts };
}

// ---- answers ---------------------------------------------------------------

const isObject = (value) => value !== null && typeof value === "object" && !Array.isArray(value);

function textOf(result) {
  const blocks = Array.isArray(result.content) ? result.content : [];
  return blocks
    .filter((block) => isObject(block) && block.type === "text" && typeof block.text === "string")
    .map((block) => block.text)
    .join("\n");
}

// A result's facts: its structured content, or the text when that is JSON.
export function dataOf(result) {
  if (isObject(result.structuredContent)) return result.structuredContent;
  const text = textOf(result).trim();
  if (/^[[{]/.test(text)) {
    try {
      return JSON.parse(text);
    } catch {
      // It was words.
    }
  }
  return null;
}

// What the tool said, in words. A host may hand a page only the structured
// content, with the text dropped or made of its JSON: `message` is the same
// words, so it comes first.
export function wordsOf(result) {
  const data = isObject(result.structuredContent) ? result.structuredContent : null;
  if (data && typeof data.message === "string" && data.message.trim() !== "") return data.message;
  return textOf(result);
}

// The Refusal a failed result stands for.
export function failureOf(result) {
  const body = dataOf(result);
  const error = body && isObject(body.error) ? body.error : body || {};
  const kind = typeof error.kind === "string" ? error.kind : "failed";
  const text = typeof error.text === "string" && error.text ? error.text : textOf(result) || "That did not work.";
  return new Refusal(
    kind,
    text,
    typeof error.command === "string" ? error.command : undefined,
    typeof error.code === "number" ? error.code : undefined,
    STATUS[kind] || (kind === "failed" ? 500 : undefined),
  );
}

function hostRefusal(error) {
  if (!(error instanceof HostError)) return error;
  switch (error.kind) {
    case "no-host":
      return new Refusal("failed", "This page is not inside a chat window, so it cannot ask the container anything.");
    case "timeout":
      return Object.assign(new Refusal("gone", "This page asks the container through your chat window, and no answer came in time. Try again, or ask your agent."), {
        title: "Your chat window did not answer",
      });
    case "closed":
      return new Refusal("cancelled", "The chat window has closed this page.");
    case "cancelled":
      return error;
    default:
      // Many chat programs wait a minute for a tool, and no longer.
      if (/\btimed? ?out\b/i.test(error.text)) {
        return Object.assign(new Refusal("gone", "Your chat window waited for an answer and gave up. If its question is still open, close it. Then look under Processes whether something started, and try again if not."), {
          title: "Your chat window gave up waiting",
        });
      }
      return new Refusal(
        "refused",
        `Your chat window did not let this page ask the container (it said: ${error.text.replace(/[.\s]+$/, "")}). Ask your agent instead.`,
      );
  }
}

async function call(name, args, options) {
  let result;
  try {
    result = await callTool(name, args, options);
  } catch (error) {
    if (error instanceof HostError && error.kind === "cancelled") {
      throw new DOMException("The call was given up.", "AbortError");
    }
    throw hostRefusal(error);
  }
  if (result.isError === true) throw failureOf(result);
  return result;
}

// ---- asking and changing ----------------------------------------------------

// An operation that changes nothing: its answer, or a Refusal.
export async function ask(op, args, options) {
  const result = await call("page_read", { op, args: args || {} }, { signal: options && options.signal });
  const data = dataOf(result);
  if (data === null) return wordsOf(result);
  // An answer that is a text or a list stands in an object, as MCP wants it.
  const keys = isObject(data) ? Object.keys(data) : [];
  return keys.length === 1 && keys[0] === "value" ? data.value : data;
}

// The programs and the verb of a change, in the words the model is told.
const VERBS = {
  "recipe.install": ["installing", "installed"],
  "recipe.install-many": ["installing", "installed"],
  "recipe.update": ["updating", "updated"],
  "recipe.remove": ["removing", "removed"],
  "recipe.remove-many": ["removing", "removed"],
};
const PLAIN_NAME = /^(?:[a-z0-9._-]{1,64}:)?[a-z0-9][a-z0-9._-]{0,127}$/;
const started = new Map();

function programsOf(args, answer) {
  const listed = answer && Array.isArray(answer.programs) ? answer.programs : null;
  if (listed) {
    return listed
      .filter((one) => isObject(one) && PLAIN_NAME.test(String(one.name)))
      .map((one) => (one.version && /^[A-Za-z0-9._+~:-]{1,40}$/.test(String(one.version)) ? `${one.name} ${one.version}` : String(one.name)));
  }
  const names = [];
  if (args && typeof args.name === "string") names.push(args.name);
  if (args && Array.isArray(args.names)) names.push(...args.names.filter((one) => typeof one === "string"));
  return names.filter((one) => PLAIN_NAME.test(one));
}

function nameList(programs) {
  if (programs.length <= 1) return programs.join("");
  return `${programs.slice(0, -1).join(", ")} and ${programs[programs.length - 1]}`;
}

// A fixed sentence, from the operation and checked names only.
function tellModel(verb, op, args, answer) {
  const programs = programsOf(args, answer);
  if (!VERBS[op] || !programs.length) return;
  const where = known.container && PLAIN_NAME.test(known.container) ? known.container : "the container";
  updateContext(`The person ${verb === "start" ? `started ${VERBS[op][0]}` : VERBS[op][1]} ${nameList(programs)} in ${where}.`);
}

// An operation that changes something: its answer, or {run: id}, or a Refusal.
export async function change(op, args) {
  let result;
  try {
    result = await call("page_change", { op, args: args || {} }, { timeout: CHANGE_MS });
  } catch (failure) {
    if (failure instanceof Refusal && failure.kind === "ask-agent") await askAgent(failure);
    throw failure;
  }
  const data = dataOf(result);
  const answer = data === null ? {} : data;
  if (answer.run) {
    started.set(String(answer.run), { op, args, answer });
    tellModel("start", op, args, answer);
  }
  return answer;
}

// The page may not do this alone here: put the fixed sentence in the chat if
// the host takes it. The Refusal says `sent`, and the page shows the sentence
// with Copy either way.
async function askAgent(failure) {
  const text = String(failure.text || "")
    // eslint-disable-next-line no-control-regex
    .replace(/[\u0000-\u0008\u000b-\u001f\u007f]/g, "")
    .slice(0, 2000);
  // A host that refuses messages from a page: the sentence is shown to copy.
  const sent = await sendMessage(text);
  failure.text = text;
  failure.sent = sent;
}

// ---- runs ---------------------------------------------------------------------

function endOf(answer) {
  const run = isObject(answer.run) ? answer.run : null;
  const end = isObject(answer.end) ? answer.end : run && isObject(run.end) ? run.end : null;
  const running = run && typeof run.running === "boolean" ? run.running : typeof answer.running === "boolean" ? answer.running : null;
  const state = typeof answer.state === "string" ? answer.state : "";
  const over = Boolean(end) || running === false || (state !== "" && state !== "running") || typeof answer.exit_code === "number";
  if (!over) return null;
  const body = end || {};
  return {
    code: typeof body.code === "number" ? body.code : typeof answer.exit_code === "number" ? answer.exit_code : undefined,
    signal: typeof body.signal === "number" ? body.signal : undefined,
    ended: typeof body.ended === "number" ? body.ended : undefined,
    answer: body.answer !== undefined ? body.answer : answer.result,
  };
}

function abortOf(signal) {
  return signal && signal.reason instanceof Error ? signal.reason : new DOMException("The follow was ended.", "AbortError");
}

// Follow a run from line `from`; onLine gets each line. Resolves with its end.
// `signal` ends the read when the page that asked goes away. `onOpen` is
// called when the first answer has come.
export async function follow(id, from, onLine, signal, onOpen) {
  let seen = Math.max(0, Number(from || 1) - 1);
  let opened = false;
  for (;;) {
    if (signal && signal.aborted) throw abortOf(signal);
    const asked = Date.now();
    let result;
    try {
      // The run with its events, as Recipe gave them. `run_status` has words.
      result = await call("page_read", { op: "run.read", args: { run: String(id), after: seen, wait_secs: WAIT_SECS } }, { signal, timeout: FOLLOW_MS });
    } catch (failure) {
      if (signal && signal.aborted) throw abortOf(signal);
      throw failure;
    }
    const answer = dataOf(result) || {};
    if (!opened) {
      opened = true;
      if (onOpen) onOpen();
    }
    const lines = Array.isArray(answer.lines) ? answer.lines : [];
    for (const line of lines) {
      if (!isObject(line)) continue;
      if (typeof line.n === "number" && line.n > seen) seen = line.n;
      onLine(line);
    }
    const end = endOf(answer);
    if (end && answer.more !== true) {
      afterEnd(String(id), end);
      return end;
    }
    // More lines are waiting: ask again at once. Otherwise the server waited;
    // one that answered at once with nothing is not asked in a hurry.
    if (answer.more !== true && !lines.length && Date.now() - asked < 1000) {
      await new Promise((resolve) => setTimeout(resolve, 1000));
    }
  }
}

function afterEnd(id, end) {
  const asked = started.get(id);
  if (!asked) return;
  started.delete(id);
  if (end.code === 0) tellModel("done", asked.op, asked.args, asked.answer);
}

// Ask a run to stop.
export async function stop(id) {
  const result = await call("stop_run", { run: String(id) });
  return dataOf(result) || {};
}

// Every run this account may see, newest first.
export async function runs() {
  const answer = await ask("runs.list", {});
  return answer && Array.isArray(answer.runs) ? answer.runs : [];
}

// Which shell this is: one place, "in this container".
export async function hello() {
  return {
    shell: "mcp",
    places: ["me"],
    container: known.container || "",
    host: known.container || "",
    signed_in: true,
    admin: false,
    roots: 1,
    look: "acornos",
    os: { name: "", version: "" },
  };
}
