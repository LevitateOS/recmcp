// The conversation with the host: MCP Apps (specification 2026-01-26), JSON-RPC
// over postMessage. No library; this file is all of it.
//
// What it keeps to:
//  - only the parent window is believed, and only well-formed messages;
//  - a message it does not know is left alone (a request of an unknown kind is
//    answered "not found", so the host does not wait for it);
//  - every request has a time limit, and a late answer is dropped;
//  - at most three calls of tools are under way: a host may allow only four;
//  - a host that answers less than expected still works: whatever is missing
//    has a default, and the page shows the tool's own result.

const VERSION = "2026-01-26";
const INIT_MS = 5000;
const CALL_MS = 30000;
const SHORT_MS = 10000;
const MESSAGE_MS = 120000;
const MAX_CALLS = 3;

// Why a request failed. api.js turns these into Refusals.
export class HostError extends Error {
  constructor(kind, text, code) {
    super(text);
    this.name = "HostError";
    this.kind = kind;
    this.text = text;
    this.code = code;
  }
}

const parent = window.parent && window.parent !== window ? window.parent : null;
const handlers = {};
const pending = new Map();
const waiting = [];
let slots = 0;
let nextId = 1;
let context = {};
let capabilities = {};
let hostInfo = null;
let answered = false;
let closed = false;

const isObject = (value) => value !== null && typeof value === "object" && !Array.isArray(value);

function post(message) {
  if (!parent) return false;
  try {
    parent.postMessage({ jsonrpc: "2.0", ...message }, "*");
    return true;
  } catch {
    return false;
  }
}

function emit(name, ...args) {
  const handler = handlers[name];
  if (typeof handler !== "function") return;
  try {
    handler(...args);
  } catch {
    // The page's own fault does not end the conversation.
  }
}

// ---- requests ---------------------------------------------------------------

function request(method, params, { timeout = CALL_MS, signal } = {}) {
  if (!parent) return Promise.reject(new HostError("no-host", "This page is not inside a chat window."));
  if (closed) return Promise.reject(new HostError("closed", "The chat window has closed this page."));
  if (signal && signal.aborted) return Promise.reject(new HostError("cancelled", "It was given up."));
  return new Promise((resolve, reject) => {
    const id = nextId;
    nextId += 1;
    let onAbort = null;
    const finish = (settle, value) => {
      if (!pending.has(id)) return;
      pending.delete(id);
      clearTimeout(timer);
      if (signal && onAbort) signal.removeEventListener("abort", onAbort);
      settle(value);
    };
    const timer = setTimeout(() => {
      finish(reject, new HostError("timeout", "The chat window did not answer in time."));
    }, timeout);
    pending.set(id, {
      resolve: (value) => finish(resolve, value),
      reject: (error) => finish(reject, error),
    });
    if (signal) {
      onAbort = () => finish(reject, new HostError("cancelled", "It was given up."));
      signal.addEventListener("abort", onAbort, { once: true });
    }
    if (!post({ id, method, params })) {
      finish(reject, new HostError("no-host", "The chat window could not be reached."));
    }
  });
}

function takeSlot(signal) {
  return new Promise((resolve, reject) => {
    if (signal && signal.aborted) {
      reject(new HostError("cancelled", "It was given up."));
      return;
    }
    if (slots < MAX_CALLS) {
      slots += 1;
      resolve();
      return;
    }
    const entry = { resolve, reject, onAbort: null };
    if (signal) {
      entry.onAbort = () => {
        const at = waiting.indexOf(entry);
        if (at >= 0) waiting.splice(at, 1);
        reject(new HostError("cancelled", "It was given up."));
      };
      signal.addEventListener("abort", entry.onAbort, { once: true });
    }
    waiting.push(entry);
  });
}

function giveSlot() {
  const next = waiting.shift();
  if (next) {
    next.resolve();
    return;
  }
  slots = Math.max(0, slots - 1);
}

// Call a tool of this server through the host: its CallToolResult.
export async function callTool(name, args, options = {}) {
  await takeSlot(options.signal);
  const held = { value: true };
  const release = () => {
    if (held.value) {
      held.value = false;
      giveSlot();
    }
  };
  // Giving the call up gives its place up at once, though the host goes on
  // with it for a while.
  if (options.signal) options.signal.addEventListener("abort", release, { once: true });
  try {
    const result = await request("tools/call", { name, arguments: args || {} }, options);
    return isObject(result) ? result : {};
  } finally {
    if (options.signal) options.signal.removeEventListener("abort", release);
    release();
  }
}

// These three answer true when the host did it and false when it did not (it
// refused, kept silent for too long, or has no such thing); they never throw.
// The fixed sentence of a refusal, into the chat as the person's own message.
export async function sendMessage(text) {
  const block = { type: "text", text: String(text) };
  // The specification's text shows one block, its types and the official
  // library want a list. A host that does not know one form has delivered
  // nothing. One that says no for another reason is not asked twice.
  for (const content of [[block], block]) {
    try {
      const result = await request("ui/message", { role: "user", content }, { timeout: MESSAGE_MS });
      return !(isObject(result) && result.isError === true);
    } catch (error) {
      if (!(error instanceof HostError) || ![-32602, -32603].includes(error.code)) return false;
    }
  }
  return false;
}

// What the model should know the next time it is asked.
export const updateContext = (text) =>
  yes(request("ui/update-model-context", { content: [{ type: "text", text: String(text) }] }, { timeout: SHORT_MS }));

// An address in the person's own browser, after the host has asked them.
export const openLink = (url) => yes(request("ui/open-link", { url: String(url) }, { timeout: MESSAGE_MS }));

function yes(promise) {
  return promise.then(
    () => true,
    () => false,
  );
}

// The mode the host answers with, which may not be the one asked for.
export async function requestDisplayMode(mode) {
  const result = await request("ui/request-display-mode", { mode }, { timeout: SHORT_MS });
  return isObject(result) && typeof result.mode === "string" ? result.mode : null;
}

// The size of what is drawn. The host may follow it or not.
export function reportSize(width, height) {
  post({ method: "ui/notifications/size-changed", params: { width, height } });
}

// ---- what the host told ------------------------------------------------------

export function info() {
  const dimensions = isObject(context.containerDimensions) ? context.containerDimensions : {};
  const styles = isObject(context.styles) && isObject(context.styles.variables) ? context.styles.variables : {};
  return {
    inside: Boolean(parent),
    answered,
    hostName: hostInfo && typeof hostInfo.name === "string" ? hostInfo.name : "",
    theme: context.theme === "light" || context.theme === "dark" ? context.theme : "",
    displayMode: typeof context.displayMode === "string" ? context.displayMode : "inline",
    displayModes: Array.isArray(context.availableDisplayModes) ? context.availableDisplayModes.map(String) : [],
    fixedHeight: typeof dimensions.height === "number" ? dimensions.height : null,
    maxHeight: typeof dimensions.maxHeight === "number" ? dimensions.maxHeight : null,
    openLinks: isObject(capabilities.openLinks),
    toolName:
      isObject(context.toolInfo) && isObject(context.toolInfo.tool) && typeof context.toolInfo.tool.name === "string"
        ? context.toolInfo.tool.name
        : "",
    fonts: {
      sans: typeof styles["--font-sans"] === "string" ? styles["--font-sans"] : "",
      mono: typeof styles["--font-mono"] === "string" ? styles["--font-mono"] : "",
    },
    safe: isObject(context.safeAreaInsets) ? context.safeAreaInsets : null,
  };
}

function mergeContext(change) {
  if (!isObject(change)) return;
  const styles = isObject(change.styles) ? change.styles : null;
  const before = isObject(context.styles) ? context.styles : {};
  context = { ...context, ...change };
  if (styles) {
    context.styles = {
      ...before,
      ...styles,
      variables: { ...(isObject(before.variables) ? before.variables : {}), ...(isObject(styles.variables) ? styles.variables : {}) },
    };
  }
}

function incomingRequest(message) {
  const { id, method } = message;
  if (method === "ping") {
    post({ id, result: {} });
  } else if (method === "ui/resource-teardown") {
    teardown().then(
      () => post({ id, result: {} }),
      () => post({ id, result: {} }),
    );
  } else {
    post({ id, error: { code: -32601, message: "Not found" } });
  }
}

function incomingNotification(message) {
  const params = isObject(message.params) ? message.params : {};
  switch (message.method) {
    case "ui/notifications/tool-input":
      emit("input", isObject(params.arguments) ? params.arguments : {});
      break;
    case "ui/notifications/tool-result":
      emit("result", params);
      break;
    case "ui/notifications/tool-cancelled":
      emit("cancelled", typeof params.reason === "string" ? params.reason : "");
      break;
    case "ui/notifications/host-context-changed":
      mergeContext(params);
      emit("context");
      break;
    default:
      // Partial input, sandbox messages and the rest are not for this page.
      break;
  }
}

function incomingResponse(message) {
  const entry = pending.get(message.id);
  if (!entry) return;
  if (isObject(message.error)) {
    const text = typeof message.error.message === "string" && message.error.message ? message.error.message : "The chat window said no.";
    entry.reject(new HostError("refused", text, typeof message.error.code === "number" ? message.error.code : undefined));
  } else if ("result" in message) {
    entry.resolve(message.result);
  }
}

window.addEventListener("message", (event) => {
  if (!parent || event.source !== parent) return;
  const message = event.data;
  if (!isObject(message)) return;
  if (message.jsonrpc !== undefined && message.jsonrpc !== "2.0") return;
  const hasId = message.id !== undefined && message.id !== null;
  if (typeof message.method === "string") {
    if (hasId) incomingRequest(message);
    else incomingNotification(message);
  } else if (hasId) {
    incomingResponse(message);
  }
});

// ---- starting and ending -----------------------------------------------------

// Say hello. `on` has `input`, `result`, `cancelled`, `context` and `teardown`.
// The answer is {inside, answered}: `answered` is false when the host said
// nothing usable, and the page goes on with what it has.
export async function connect(on) {
  Object.assign(handlers, on);
  if (!parent) return { inside: false, answered: false };
  try {
    const result = await request(
      "ui/initialize",
      {
        protocolVersion: VERSION,
        appInfo: { name: "recmcp", version: "1" },
        appCapabilities: { availableDisplayModes: ["inline", "fullscreen"] },
      },
      { timeout: INIT_MS },
    );
    if (isObject(result)) {
      answered = true;
      hostInfo = isObject(result.hostInfo) ? result.hostInfo : null;
      capabilities = isObject(result.hostCapabilities) ? result.hostCapabilities : {};
      context = isObject(result.hostContext) ? result.hostContext : {};
    }
  } catch {
    // Less than expected: the notification below still goes, and what comes
    // later is taken as it comes.
  }
  post({ method: "ui/notifications/initialized", params: {} });
  emit("context");
  return { inside: true, answered };
}

// The host is about to take this page away: end what is under way.
export async function teardown() {
  if (closed) return;
  closed = true;
  for (const entry of [...pending.values()]) entry.reject(new HostError("closed", "The chat window has closed this page."));
  for (const entry of waiting.splice(0)) entry.reject(new HostError("closed", "The chat window has closed this page."));
  await new Promise((resolve) => {
    const done = () => resolve();
    try {
      const wait = handlers.teardown ? handlers.teardown() : null;
      Promise.resolve(wait).then(done, done);
    } catch {
      done();
    }
    setTimeout(done, 1000);
  });
}
