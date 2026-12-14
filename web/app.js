// The bar of pages, and which page is open: the frame of the view a host shows.
//
// A page is a module under pages/ with `read(params)` and `draw(data, params)`
// (and, if it wants, `leave`, `forget`, `canLeave`), as in recweb. There is no
// address: the route is kept here, and a link to "#/program/rg" opens that page
// without leaving the document. Nothing is stored; a sandboxed view has no
// storage.
//
// The first picture comes from the tool's own result, so something is shown
// even where the host lets the page call nothing.

import { add, el } from "./kit/dom.js";
import { panel, problem } from "./kit/panel.js";
import { placesOf, readPlaces } from "./kit/shell.js";
import { marksOf } from "./kit/words.js";
import { attach } from "./kit/frame.js";
import * as api from "./api.js";
import * as host from "./host.js";
import { pages } from "./pages.js";

const DEFAULT_PATH = "/overview";
// The page reads again on coming back only after this long away.
const AWAY_SECONDS = 20;
// Most a view is high in a chat, unless the host says less.
const CHAT_HEIGHT = 700;
const MIN_HEIGHT = 240;
// After this long without an answer the page says so.
const HINT_MS = 6000;

// The pages the bar offers, in this order, for those that exist.
const BAR = [
  ["/overview", "Overview"],
  ["/browse", "Browse"],
  ["/installed", "Installed"],
  ["/storage", "Storage"],
  ["/sources", "Sources"],
  ["/files", "Files"],
  ["/processes", "Processes"],
  ["/image", "New image"],
];

// The acorn of the design, in one path.
const LOGO =
  "M12 3.2c.5 0 .9.4.9.9v1.1c3.6.3 6.4 2.2 6.4 4.4 0 .6-.5 1-1.1 1H5.800c-.6 0-1.100-.4-1.100-1 0-2.200 2.800-4.100 6.400-4.400V4.100c0-.5.4-.9.9-.9zM6.200 12.200h11.600c0 4.400-3.200 7.400-5.800 8.900-2.600-1.500-5.800-4.500-5.800-8.900z";

const state = {
  root: null,
  nameLabel: null,
  nav: null,
  menu: null,
  main: null,
  slot: null,
  said: null,
  againButton: null,
  fullButton: null,
  links: [],
  badges: new Map(),
  loaded: new Set(),
  route: null,
  params: null,
  page: null,
  seq: 0,
  railPath: "",
  cameFrom: "",
  typed: false,
  awayAt: 0,
  statusText: "",
  statusFromPage: false,
  flashText: "",
  flashTimer: 0,
  focusFirst: false,
  container: "",
  // The first picture is drawn once; a person's own move ends the wait for it.
  opened: false,
  moved: false,
  input: null,
  fixed: false,
  mode: "inline",
  asking: false,
  startedAt: Date.now(),
  // The host has sent the tool's result (or its cancellation).
  heard: false,
};

// ---- the frame ------------------------------------------------------------------

function logo() {
  return el("svg", { viewBox: "0 0 24 24", "aria-hidden": "true" }, el("path", { d: LOGO, fill: "currentColor" }));
}

function theme() {
  const told = host.info().theme;
  if (told) return told;
  return window.matchMedia && window.matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
}

const SAFE_FONT = /^[A-Za-z0-9 ,"'._-]{1,200}$/;

// Light or dark as the host says, at once; letters as the host has them; and
// whether the view fills its space (a panel, full screen) or is as high as its
// pages, up to a limit (the chat).
function paint() {
  const root = state.root;
  if (!root) return;
  const told = host.info();
  const look = theme();
  state.mode = told.displayMode;
  state.fixed = told.fixedHeight !== null || told.displayMode !== "inline";
  root.className = `rw view rel acornos ${look} ${state.fixed ? "fill" : "grow"}`;
  const limit = told.maxHeight !== null ? Math.max(MIN_HEIGHT, Math.min(CHAT_HEIGHT, told.maxHeight)) : CHAT_HEIGHT;
  root.style.setProperty("--view-max", `${limit}px`);
  for (const [name, value] of [
    ["--font-sans", told.fonts.sans],
    ["--font-mono", told.fonts.mono],
  ]) {
    if (value && SAFE_FONT.test(value)) root.style.setProperty(name, value);
    else root.style.removeProperty(name);
  }
  // What shows around and under the view is the look's own surface.
  const html = document.documentElement;
  html.style.colorScheme = look;
  html.style.background = getComputedStyle(root).getPropertyValue("--surface");
  if (state.fullButton) {
    const offered = told.displayModes.includes("fullscreen") || told.displayMode === "fullscreen";
    state.fullButton.hidden = !offered;
    state.fullButton.textContent = told.displayMode === "fullscreen" ? "Leave full screen" : "Full screen";
  }
  reportSoon();
}

function railLink(path, title) {
  const badge = el("span", { class: "badge gone" });
  const link = el("a", { href: `#${path}` }, title, badge);
  return { path, link, badge };
}

function bar() {
  const entries = BAR.filter(([path]) => pages[path]);
  const top = railLink;
  const nav = el("nav", { "aria-label": "Pages" });
  const rail = el("div", { class: "rail" });
  state.links = [];
  for (const [path, title] of entries) {
    const one = top(path, title);
    const two = top(path, title);
    nav.append(one.link);
    rail.append(two.link);
    state.links.push(one, two);
  }
  state.nameLabel = el("span", { class: "nm" }, "Container");
  const id = el("span", { class: "id" }, logo(), state.nameLabel);
  state.nav = nav;
  state.menu = el("details", { class: "mbtn" }, el("summary", {}, "Pages"), rail);
  return el("header", { class: "vb" }, id, nav, state.menu);
}

function build() {
  document.body.textContent = "";
  const root = el("div", { class: "rw view rel acornos dark grow" });
  const skip = el("a", { class: "skiplink", href: "#" }, "Skip to the page");
  skip.addEventListener("click", (event) => {
    event.preventDefault();
    state.main.focus();
  });

  state.slot = el("div", { class: "slot" });
  state.main = el("main", { class: "page", id: "page", tabindex: "-1" }, state.slot);
  // Text typed into a field of the page is not thrown away by a read of its own.
  state.main.addEventListener("input", () => {
    state.typed = true;
  });

  state.said = el("span", { class: "said", role: "status", "aria-live": "polite" });
  state.againButton = el("button", { type: "button" }, "Read again");
  state.againButton.addEventListener("click", () => readAgain(false));
  state.fullButton = el("button", { type: "button", hidden: true }, "Full screen");
  state.fullButton.addEventListener("click", askDisplayMode);
  const status = el("footer", { class: "status" }, state.said, el("span", { class: "sp" }), state.fullButton, state.againButton);

  root.append(skip, bar(), state.main, status);
  document.body.append(root);
  state.root = root;
  root.addEventListener("click", onLink);
  // Escape closes the menu of pages and gives the focus back to its button.
  root.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || !state.menu || !state.menu.open) return;
    event.preventDefault();
    state.menu.open = false;
    const summary = state.menu.querySelector("summary");
    if (summary) summary.focus();
  });
  paint();
}

// A link of the page is the frame's to follow: "#/path" opens a page, an
// address outside goes to the host, which asks the person.
function onLink(event) {
  if (event.defaultPrevented || event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey) return;
  const link = event.target instanceof Element ? event.target.closest("a[href]") : null;
  if (!link || !state.root.contains(link)) return;
  const href = link.getAttribute("href") || "";
  if (href.startsWith("#")) {
    event.preventDefault();
    if (href.length > 1 && href !== "#") {
      state.moved = true;
      go(href.slice(1), true);
    }
  } else if (/^https?:\/\//i.test(href)) {
    event.preventDefault();
    openOutside(href);
  } else {
    event.preventDefault();
  }
}

async function openOutside(address) {
  if (await host.openLink(address)) return;
  flash(`Your chat window did not open it. The address is ${address}`, 12000);
}

async function askDisplayMode() {
  const want = host.info().displayMode === "fullscreen" ? "inline" : "fullscreen";
  try {
    await host.requestDisplayMode(want);
  } catch {
    flash("Your chat window did not change the size.");
  }
}

// ---- the status line ------------------------------------------------------------

function paintStatus() {
  if (!state.said) return;
  state.said.textContent = state.flashText || state.statusText;
}

function setStatus(text) {
  state.statusFromPage = true;
  state.statusText = text || "";
  paintStatus();
}

function flash(text, ms = 4000) {
  state.flashText = text || "";
  paintStatus();
  clearTimeout(state.flashTimer);
  if (text) {
    state.flashTimer = setTimeout(() => {
      state.flashText = "";
      paintStatus();
    }, ms);
  }
}

function setBadge(path, count) {
  state.badges.set(path, Number(count) || 0);
  for (const entry of state.links) {
    if (entry.path === path) paintBadge(entry, state.badges.get(path) || 0);
  }
}

function paintBadge(entry, count) {
  if (count > 0) {
    entry.badge.textContent = String(count);
    entry.badge.className = "badge";
    entry.badge.setAttribute("aria-label", `${count} can be updated`);
  } else {
    entry.badge.textContent = "";
    entry.badge.className = "badge gone";
    entry.badge.removeAttribute("aria-label");
  }
}

// A run is the page of what it changed: its page says which.
function setRail(path) {
  state.railPath = path || "";
  if (state.route) markRail(state.route);
}

function markRail(route) {
  let same = route.path;
  if (route.path === "/run") same = state.railPath || "/installed";
  // A program is found in Browse, unless the person came from Installed.
  else if (route.path === "/program") same = state.cameFrom === "/installed" ? "/installed" : "/browse";
  for (const entry of state.links) {
    const on = entry.path === same;
    entry.link.classList.toggle("on", on);
    if (on) entry.link.setAttribute("aria-current", "page");
    else entry.link.removeAttribute("aria-current");
  }
  // On a narrow view the pages are a menu; choosing one closes it.
  if (state.menu) state.menu.open = false;
}

function setName(name) {
  if (!name || name === state.container) return;
  state.container = name;
  api.learn({ container: name });
  if (state.nameLabel) state.nameLabel.textContent = name;
}

// ---- the route ------------------------------------------------------------------

function decode(text) {
  try {
    return decodeURIComponent(text);
  } catch {
    return text;
  }
}

function parseRoute(text) {
  let raw = String(text || "").replace(/^#/, "");
  if (!raw || raw === "/") raw = DEFAULT_PATH;
  if (!raw.startsWith("/")) raw = `/${raw}`;
  const [pathPart, queryPart] = raw.split("?");
  const parts = pathPart.split("/").filter(Boolean).map(decode);
  const path = `/${parts.shift() || DEFAULT_PATH.slice(1)}`;
  const query = new URLSearchParams(queryPart || "");
  const first = parts[0] || "";
  // `params.path` is a file path of the page (the Files page reads it from
  // `?path=`), not the route, which is `params.route`.
  const params = {
    path: query.get("path") || "",
    route: path,
    parts,
    query,
    name: first,
    id: first,
    place: query.get("place") || "",
    runs: first.split(",").filter(Boolean),
    raw,
    auto: false,
  };
  // Every query key is also a name on the params.
  for (const [key, value] of query) {
    if (params[key] === undefined || params[key] === "") params[key] = value;
  }
  return { path, parts, query, params, raw };
}

// Open a page, as "/program/ripgrep". `byPerson` is a press or a link.
async function go(path, byPerson = false) {
  if (byPerson) state.moved = true;
  const route = parseRoute(path);
  if (!(await mayLeave())) return;
  await show(route, false, true);
}

function readAgain(auto = true) {
  if (!state.route) return Promise.resolve();
  return show(state.route, auto, false);
}

// A page may say canLeave(): a promise of whether it may be left now.
async function mayLeave() {
  const page = state.page;
  if (!page || typeof page.canLeave !== "function") return true;
  if (state.asking) return false;
  state.asking = true;
  try {
    return await page.canLeave();
  } finally {
    state.asking = false;
  }
}

function leavePage() {
  const page = state.page;
  state.page = null;
  if (page && typeof page.leave === "function") {
    try {
      page.leave();
    } catch {
      // The page is going; nothing it says now is waited for.
    }
  }
}

function readStatus() {
  const at = new Date().toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  return `Read at ${at}`;
}

function setTitle(route) {
  const heading = state.slot && state.slot.querySelector("h1");
  const words = heading && heading.textContent ? heading.textContent.trim() : "";
  document.title = words || route.path.slice(1) || "recmcp";
}

function failWith(error, route) {
  if (!state.slot) return;
  const kept = state.slot.contains(document.activeElement);
  state.slot.replaceChildren(problem(error, () => show(route, true)));
  setTitle(route);
  if (state.focusFirst || kept || !document.activeElement || document.activeElement === document.body) {
    state.focusFirst = false;
    const heading = state.slot.querySelector("h1, h2");
    if (heading) {
      heading.setAttribute("tabindex", "-1");
      heading.focus({ preventScroll: true });
    }
  }
}

function focusHeading() {
  const heading = state.slot && state.slot.querySelector("h1");
  const target = heading || state.main;
  if (!target) return;
  if (!target.hasAttribute("tabindex")) target.setAttribute("tabindex", "-1");
  target.focus({ preventScroll: true });
}

function pageOf(path) {
  const found = pages[path];
  return found ? found.page || found : null;
}

// Show the page of `route`. `auto` is a read the page makes by itself. `moved`
// is a change of page by a click: then the focus goes to the page's heading.
// `first` is the page after the first picture: a page that cannot be read
// leaves the picture where it is.
async function show(route, auto, moved = false, first = false) {
  const token = ++state.seq;
  const again = Boolean(state.route && state.route.raw === route.raw);
  const scroll = state.main.scrollTop;
  leavePage();
  state.statusText = "";
  paintStatus();
  if (state.route && state.route.path !== "/program" && state.route.path !== "/run") state.cameFrom = state.route.path;
  if (route.path !== "/run") state.railPath = "";
  state.route = route;
  route.params.auto = auto;
  state.params = route.params;
  state.typed = false;
  markRail(route);
  const hadFocus = again && state.slot.contains(document.activeElement) && document.activeElement !== state.slot;
  // A page read again stays on the screen until the new one is ready, and so
  // does the first picture.
  if (!again && !first) {
    const reading = el("p", { class: "dim" }, "Reading…");
    // A host that says nothing: say so where the person looks, at once if the
    // view has already been waiting that long.
    const late = !state.heard && Date.now() - state.startedAt >= HINT_MS;
    state.slot.replaceChildren(reading, late ? silenceHint() : null);
    if (!late) {
      setTimeout(() => {
        if (reading.isConnected) state.slot.replaceChildren(el("p", { class: "dim" }, "Reading…"), silenceHint());
      }, HINT_MS);
    }
  }

  const page = pageOf(route.path);
  const failure = (error) => {
    if (token !== state.seq) return;
    if (first) {
      setStatus(`This page could not read more from the container. ${error && error.text ? error.text : error && error.message ? error.message : ""}`.trim());
      return;
    }
    failWith(error, route);
  };
  if (!page) {
    failure(new api.Refusal("bad-request", `There is no page called ${route.path}.`));
    return;
  }
  state.page = page;
  state.loaded.add(page);
  let data;
  try {
    data = typeof page.read === "function" ? await page.read(route.params) : undefined;
  } catch (error) {
    if (error && error.name === "AbortError") return;
    failure(error);
    return;
  }
  if (token !== state.seq) return;

  state.statusFromPage = false;
  try {
    const drawn = typeof page.draw === "function" ? page.draw(data, route.params) : undefined;
    state.slot.replaceChildren();
    if (drawn !== undefined && drawn !== null) add(state.slot, drawn);
  } catch (error) {
    failure(error);
    return;
  }
  if (!state.statusFromPage) {
    state.statusText = readStatus();
    paintStatus();
  }
  setTitle(route);
  if (again) state.main.scrollTop = scroll;
  const lost = !document.activeElement || document.activeElement === document.body || !document.activeElement.isConnected;
  if (moved || state.focusFirst || (lost && (hadFocus || !again) && !first)) focusHeading();
  state.focusFirst = false;
  reportSoon();
}

// ---- the number beside Installed -------------------------------------------------

async function refreshBadge() {
  if (!pages["/installed"]) return;
  try {
    const read = await readPlaces({ auto: true });
    const marks = marksOf(read, placesOf(read.everyone));
    setBadge("/installed", marks.me.length + (marks.everyone ? marks.everyone.length : 0));
  } catch {
    // The Installed page says why Recipe could not answer, when it is opened.
  }
}

// ---- the first picture ------------------------------------------------------------

const TITLES = {
  install: "Installing",
  update: "Updating",
  remove: "Removing",
};

// What did not happen after a no, by tool.
const NOTHING = {
  install: "Nothing was installed",
  update: "Nothing was updated",
  remove: "Nothing was removed",
  change_sources: "Nothing was changed",
  clean_up: "Nothing was cleaned up",
  run_command: "Nothing was run",
  write_file: "Nothing was written",
};

function plainTitle(tool, data) {
  if (data && data.declined === true) return NOTHING[tool] || "Nothing was changed";
  if (TITLES[tool]) return TITLES[tool];
  const page = data && typeof data.page === "string" ? data.page : "";
  return page ? page.charAt(0).toUpperCase() + page.slice(1) : state.container || "Container";
}

// What the tool said, in words: all this page can show when it may call nothing.
function picture(title, text) {
  const lines = String(text || "")
    .split("\n")
    .map((one) => one.trimEnd())
    .filter((one) => one.trim() !== "")
    .slice(0, 60);
  return el(
    "div",
    { class: "stack" },
    el("div", { class: "hd" }, el("div", {}, el("h1", {}, title))),
    panel(null, {}, ...(lines.length ? lines.map((one) => el("p", {}, one)) : [el("p", { class: "dim" }, "The container said nothing.")])),
  );
}

const enc = encodeURIComponent;

// Which page a tool's call opens, from what was asked and what came back.
function routeOf(tool, input, data) {
  const ids = (list) =>
    (Array.isArray(list) ? list : [])
      .map((one) => (typeof one === "string" ? one : one && (one.run || one.id)))
      .filter((one) => typeof one === "string" && /^r-[A-Za-z0-9-]+$/.test(one));
  if (tool === "install" || tool === "update" || tool === "remove" || (!tool && data && Array.isArray(data.runs))) {
    const runs = ids(data && data.runs);
    return runs.length ? `/run/${runs.map(enc).join(",")}` : "/installed";
  }
  const page = String((input && input.page) || (data && data.page) || "overview");
  const name = input && typeof input.name === "string" ? input.name : "";
  switch (page) {
    case "program":
      return name ? `/program/${enc(name)}` : "/browse";
    case "run": {
      const run = input && typeof input.run === "string" ? input.run : "";
      return run ? `/run/${enc(run)}` : "/processes";
    }
    case "files":
      return input && typeof input.path === "string" && input.path ? `/files?path=${enc(input.path)}` : "/files";
    case "browse":
    case "installed":
    case "storage":
    case "sources":
    case "processes":
    case "image":
    case "overview":
      return `/${page}`;
    default:
      return DEFAULT_PATH;
  }
}

function onResult(result) {
  state.heard = true;
  if (state.moved) return;
  const data = api.dataOf(result) || {};
  if (typeof data.container === "string") setName(data.container);
  const tool = host.info().toolName;
  state.opened = true;
  if (result.isError === true) {
    const failure = api.failureOf(result);
    state.slot.replaceChildren(problem(failure, () => go(DEFAULT_PATH, true)));
    setTitle({ path: "" });
    reportSoon();
    return;
  }
  // Something now, from the tool's own words; the page that reads more
  // replaces it when it can.
  state.slot.replaceChildren(picture(plainTitle(tool, data), api.wordsOf(result)));
  // A no changed nothing: there is nothing to open, and what the page would
  // read next must not cover the words.
  if (data.declined === true) {
    setTitle({ path: "" });
    reportSoon();
    return;
  }
  const route = parseRoute(routeOf(tool, state.input, data));
  show(route, false, false, true).then(refreshBadge);
}

function onCancelled(reason) {
  state.heard = true;
  if (state.moved || state.opened) return;
  state.opened = true;
  state.slot.replaceChildren(
    picture("Nothing was done", reason ? `The chat window stopped this: ${reason}` : "The chat window stopped this before it ran."),
  );
}

// No result came: open what was asked, or the overview.
function openWithoutResult() {
  if (state.opened || state.moved) return;
  state.opened = true;
  const tool = host.info().toolName;
  const route = parseRoute(routeOf(tool || (state.input && state.input.page ? "show" : ""), state.input, {}));
  show(route, false, false).then(refreshBadge);
}

// What the person is told when the chat window is silent.
function silenceHint() {
  return panel(
    "Your chat window has not answered yet",
    { tone: "open" },
    el("p", {}, "This page asks the container through your chat window, and the window has said nothing. It may not let a page do that, or it is busy."),
    el("p", {}, "Wait a little, or ask your agent instead."),
  );
}

// ---- size ---------------------------------------------------------------------------

let sizeTimer = 0;
let sent = { width: 0, height: 0 };
let recent = [];

let connected = false;

function reportSoon() {
  if (state.fixed || !state.root || !connected) return;
  clearTimeout(sizeTimer);
  sizeTimer = setTimeout(report, 80);
}

// The height of what is drawn, told to the host. Only the view's own height
// counts (nothing in it is as high as the window), and a change of a pixel or
// two is not told, so a host that makes the window as high as it is told never
// makes it grow by itself. A run of many reports in a short time stops.
function report() {
  if (state.fixed || !state.root) return;
  const height = Math.ceil(state.root.getBoundingClientRect().height);
  const width = Math.ceil(document.documentElement.clientWidth);
  if (height < 1 || (Math.abs(height - sent.height) < 2 && width === sent.width)) return;
  const now = Date.now();
  recent = recent.filter((at) => now - at < 5000);
  if (recent.length >= 25) {
    sizeTimer = setTimeout(report, 2000);
    return;
  }
  recent.push(now);
  sent = { width, height };
  host.reportSize(width, height);
}

// ---- starting ---------------------------------------------------------------------

export function start() {
  build();
  attach({ go: (path) => go(path, false), readAgain, setRail, setBadge, setStatus, flash });

  if (typeof ResizeObserver === "function") new ResizeObserver(reportSoon).observe(state.root);
  window.addEventListener("resize", reportSoon);
  if (window.matchMedia) {
    const query = window.matchMedia("(prefers-color-scheme: light)");
    if (query.addEventListener) query.addEventListener("change", paint);
  }

  // Coming back to the view: read the page again after a while away, and never
  // over something the person is in the middle of.
  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      state.awayAt = Date.now();
      return;
    }
    const away = (Date.now() - state.awayAt) / 1000;
    if (away >= AWAY_SECONDS && state.route && state.route.path !== "/run" && !state.typed) readAgain(true);
  });
  window.addEventListener("run-end", refreshBadge);

  state.slot.replaceChildren(el("p", { class: "dim" }, "Waiting for your chat window…"));
  setTimeout(() => {
    if (!state.opened && !state.moved) state.slot.replaceChildren(el("p", { class: "dim" }, "Waiting for your chat window…"), silenceHint());
  }, HINT_MS);

  host
    .connect({
      input: (args) => {
        state.input = args;
      },
      result: onResult,
      cancelled: onCancelled,
      context: paint,
      teardown: () => {
        leavePage();
        clearTimeout(sizeTimer);
        clearTimeout(state.flashTimer);
      },
    })
    .then(() => {
      connected = true;
      reportSoon();
      // A host that sends the result at once has already drawn the picture.
      setTimeout(openWithoutResult, 2500);
    });
}
