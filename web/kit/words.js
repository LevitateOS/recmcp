// Sizes, times and lists in the words the pages use, and what the Recipe pages
// share: the marks Recipe puts on software and the names Recipe is given.
// Where software can be, and what that means, is `shell.js`. Nothing here compares versions or decides anything about
// software: every mark comes from Recipe.

const NUMBER = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });

function number(value, digits = 1) {
  return new Intl.NumberFormat(undefined, {
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  }).format(value);
}

// A size in bytes, as the apps say it: "1.2 MiB", "43 MiB", "812 KiB", "0 B".
export function bytes(value) {
  const size = Number(value) || 0;
  if (size === 0) return "0 B";
  const mib = size / 1048576;
  if (mib >= 1024) {
    const gib = mib / 1024;
    const whole = Math.abs(gib - Math.round(gib)) < 0.05;
    return `${number(gib, whole ? 0 : 1)} GiB`;
  }
  // Something smaller than half a MiB is not "0 MiB".
  if (size > 0 && mib < 0.5) {
    return `${NUMBER.format(Math.max(1, Math.round(size / 1024)))} KiB`;
  }
  return `${mib < 100 ? number(mib, 1) : NUMBER.format(Math.round(mib))} MiB`;
}

// A date from Unix seconds: "13 December 2026", or "13 Dec 2026" when short.
export function day(seconds, short = false) {
  const value = Number(seconds);
  if (!Number.isFinite(value) || value <= 0) return "";
  return new Intl.DateTimeFormat(undefined, {
    day: "numeric",
    month: short ? "short" : "long",
    year: "numeric",
  }).format(new Date(value * 1000));
}

// Text a stranger wrote (a recipe, a file, a command) is cut at `limit`
// characters, and says how much was left out, so that nothing is hidden in
// silence. Never HTML: callers give it to a text node.
export function cut(value, limit = 400) {
  const text = String(value === null || value === undefined ? "" : value);
  const chars = Array.from(text);
  if (chars.length <= limit) return text;
  const rest = chars.length - limit;
  return `${chars.slice(0, limit).join("")}… (${NUMBER.format(rest)} more ${rest === 1 ? "character" : "characters"} not shown)`;
}

export const cap = (text) => String(text).charAt(0).toUpperCase() + String(text).slice(1);

// A date and time, from Unix seconds: "13 December 2026 at 09:12".
export function when(seconds) {
  const value = Number(seconds);
  if (!Number.isFinite(value) || value <= 0) return "";
  const date = new Date(value * 1000);
  const time = new Intl.DateTimeFormat(undefined, { hour: "2-digit", minute: "2-digit", hour12: false }).format(date);
  return `${day(seconds)} at ${time}`;
}

// When something was done: the time alone only when it was today.
export function lately(seconds) {
  const whole = when(seconds);
  if (!whole) return "";
  const date = new Date(Number(seconds) * 1000);
  const time = whole.replace(/^.* at /, "");
  return date.toDateString() === new Date().toDateString() ? time : `${day(seconds, true)} at ${time}`;
}

// How long ago, from Unix seconds: "4 minutes ago", "just now".
export function since(seconds) {
  const value = Number(seconds);
  if (!Number.isFinite(value) || value <= 0) return "";
  const delta = Math.max(0, Date.now() / 1000 - value);
  if (delta < 45) return "just now";
  const units = [
    ["day", 86400],
    ["hour", 3600],
    ["minute", 60],
  ];
  for (const [unit, size] of units) {
    if (delta >= size) {
      const count = Math.floor(delta / size);
      return `${count} ${unit}${count === 1 ? "" : "s"} ago`;
    }
  }
  return "just now";
}

// "a, b and c".
export function list(names) {
  const items = (names || []).filter((name) => name !== null && name !== undefined && name !== "").map(String);
  if (!items.length) return "";
  if (items.length === 1) return items[0];
  return `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
}

// What a read that may fail gives: its answer, or null. A session that ended
// is not a failure to be quiet about.
export async function quiet(promise) {
  try {
    return await promise;
  } catch (error) {
    if (error && error.kind === "signed-out") throw error;
    return null;
  }
}

// The same, with the words of the failure: { answer, problem }.
export async function soft(promise) {
  try {
    return { answer: await promise, problem: "" };
  } catch (error) {
    if (error && error.kind === "signed-out") throw error;
    return { answer: null, problem: refusalText(error) };
  }
}

const CATEGORIES = {
  office: "Office",
  mail: "Mail",
  chat: "Chat",
  web: "Web",
  media: "Media",
  graphics: "Graphics",
  development: "Development",
  games: "Games",
  utilities: "Utilities",
  "drivers-codecs": "Drivers and codecs",
};

export const categoryTitle = (id) => CATEGORIES[id] || id || "";

// What a recipe is called on screen.
export const titleOf = (recipe) => (recipe && recipe.about && recipe.about.title) || (recipe && recipe.name) || "";

// What a source is called on screen.
export function originName(origin) {
  if (!origin) return "";
  if (origin.title) return origin.title;
  if (origin.name === "local") return "your own recipes";
  if (origin.name === "image") return "the recipes shipped with the system";
  return origin.name;
}

// Why a recipe does not run here: the last sentence of Recipe's reason is the
// command that installs it anyway, which these pages do not offer.
export function unavailableLine(recipe) {
  let why = String(recipe.not_runnable_reason || "");
  const anyway = why.indexOf(" To install it anyway:");
  if (anyway >= 0) why = why.slice(0, anyway);
  return why.split("\n")[0].trim();
}

// The programs only the system holds: recipes of kind `system`, and the
// libraries they need, down to the last one.
export function systemOnly(recipes) {
  const named = new Set();
  const system = recipes.filter((recipe) => recipe.about && recipe.about.kind === "system");
  const needed = (name, seen = new Set()) => {
    if (seen.has(name)) return false;
    seen.add(name);
    if (system.some((recipe) => (recipe.deps || []).includes(name))) return true;
    return recipes.some(
      (recipe) =>
        recipe.about && recipe.about.kind === "library" && (recipe.deps || []).includes(name) && needed(recipe.name, seen),
    );
  };
  for (const recipe of recipes) {
    if (recipe.about && recipe.about.kind === "system") named.add(recipe.name);
    else if (recipe.about && recipe.about.kind === "library" && needed(recipe.name)) named.add(recipe.name);
  }
  return named;
}

const RESERVED = new Set(["system-effects", "effects", "previous-kernel"]);

// Recipe's own packages: never a program in a list or in a plan.
export const isInternal = (name) => RESERVED.has(String(name || ""));

// What is said of one of the system's own programs (`part_of_system`): updated like any other, never removed.
export const PART_OF_SYSTEM = "It is part of this system: an update replaces it, and it is not removed.";

export const refusalText = (error) =>
  String((error && error.text) || (error && error.message) || error || "").trim().replace(/^Error:\s*/, "");

// A list a recipe's ABOUT names: anything else it may hold is no list at all.
export const listOf = (value) => (Array.isArray(value) ? value.map(String) : []);

export const counted = (n, one, many) => `${n} ${n === 1 ? one : many}`;

// The name Recipe is given: SOURCE:NAME, so that two sources holding one name
// cannot be confused. `list` is the answer of recipe.list.
export function qualified(list, name) {
  const found = ((list && list.recipes) || []).find((recipe) => recipe.name === name);
  return found && found.source ? `${found.source}:${name}` : name;
}

// A title the server made from asked names, without the source before each ("levitate:btop" is btop).
export const unqualified = (text) => String(text || "").replace(/\b[a-z0-9_-]+:(?=[a-z0-9])/gi, "");

// Where a program's page is, with its name encoded once. The router decodes
// once, so a name with odd characters survives the round trip.
export const programPath = (name) => `/program/${encodeURIComponent(name)}`;

// A newer recipe asks for more: exactly what Recipe called "added" or
// "raised" in the `changes` of an update.
export function updateAsksMore(update) {
  return (
    Boolean(update) &&
    Array.isArray(update.changes) &&
    update.changes.some((change) => change && (change.kind === "added" || change.kind === "raised"))
  );
}

// The command a removal runs.
export const removeCommand = (name, place) =>
  `recipe${place === "me" ? "" : " --system"} remove ${name} --machine-events --stop-on-stdin-close`;

// What taking a program out does, in words. `place` is "me", "here" or "next",
// and `places` what `placesOf` of the shell gave; `recipe` may be null (its
// recipe is gone).
export function removalWords(name, recipe, place, places) {
  const parts = [];
  if (place === "me") {
    const menu = listOf(recipe && recipe.about && recipe.about.adds && recipe.about.adds.menu);
    parts.push(
      menu.length ? `${titleOf(recipe)} leaves the applications menu and is no longer installed.` : "It is no longer installed.",
    );
  } else {
    parts.push(places.takenOut(place));
  }
  parts.push("Whatever is left of its downloads and build is removed with it.");
  const keeps = listOf(recipe && recipe.about && recipe.about.keeps);
  parts.push(
    keeps.length
      ? `What it wrote in your home folder stays: ${keeps.join(", ")}.`
      : "What it wrote in your home folder stays.",
  );
  if (place !== "me") {
    const afterwards = places.afterwards(name);
    if (afterwards) parts.push(afterwards);
  }
  return parts;
}

export function mePackages(me) {
  return ((me && me.packages) || []).filter((item) => !RESERVED.has(item.name));
}

// When a program for everyone was installed: Recipe's own date if its answer
// has one, else the newest history entry of that package whose `to` is the
// version held (an install or an update). The base system is package "base".
// No match: no date, nothing is made up. `read` is what readPlaces returned.
export function installedOn(item, read) {
  if (!item) return 0;
  if (item.installed_on) return Number(item.installed_on);
  const entries = (read && read.historyEveryone && read.historyEveryone.history) || [];
  const package_ = item.base ? "base" : item.name;
  let found = 0;
  for (const entry of entries) {
    if (entry.package !== package_ || entry.to !== item.version) continue;
    if (entry.what !== undefined && entry.what !== "install" && entry.what !== "update") continue;
    found = Math.max(found, Number(entry.at) || 0);
  }
  return found;
}

// What can be updated, in each place. `me`: Recipe's answer plus the mark each
// installed item carries. `everyone`: only for software that is active now, or
// null when Recipe could not say. `places` is what `placesOf` of the shell gave.
export function marksOf(read, places) {
  const me = ((read.updatesMe && read.updatesMe.updates) || []).map((update) => ({ ...update }));
  for (const item of mePackages(read.me)) {
    const mark = item.update;
    if (!mark || !mark.to || me.some((update) => update.name === item.name)) continue;
    me.push({ name: item.name, from: item.version, to: mark.to, reason: mark.reason });
  }
  let everyone = null;
  if (read.updatesEveryone && Array.isArray(read.updatesEveryone.updates)) {
    const names = new Set(places.here.filter((item) => !item.base).map((item) => item.name));
    everyone = read.updatesEveryone.updates.filter((update) => names.has(update.name));
  }
  return { me, everyone };
}

// What a program printed, without its colour escapes (the real Recipe sends
// them in its output and in the reasons it gives).
const ANSI = /\u001b\[[0-9;]*[A-Za-z]/g;
export function plain(value) {
  if (typeof value === "string") return value.replace(ANSI, "");
  if (Array.isArray(value)) return value.map(plain);
  if (value && typeof value === "object") return Object.fromEntries(Object.entries(value).map(([key, one]) => [key, plain(one)]));
  return value;
}

// A line of output that is itself an event or an error object, as a change
// passes on the events of the Recipe it runs. Null for any other.
export function eventLine(text) {
  if (typeof text !== "string" || !text.startsWith("{")) return null;
  try {
    const object = JSON.parse(text);
    return object && typeof object === "object" && !Array.isArray(object) && ("event" in object || "message" in object)
      ? object
      : null;
  } catch {
    return null;
  }
}
