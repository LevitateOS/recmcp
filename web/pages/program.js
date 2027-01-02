// One program: what it is, where it is, what it may use, what comes with it,
// the steps, the recipe itself, and the changes. Install and Update start at
// once; Remove asks first. Nothing here decides anything about software.

import { ask } from "../api.js";
import { el } from "../kit/dom.js";
import { panel, facts, button, copyForAgent, stack } from "../kit/panel.js";
import { before, clearNotice, notice } from "../kit/before.js";
import { startRun } from "../kit/run.js";
import { flash } from "../kit/frame.js";
import { adminLine, openAddress, placesOf, readPlaces, runsHere, says, unrunnable } from "../kit/shell.js";
import {
  bytes,
  categoryTitle,
  counted,
  cut,
  day,
  installedOn,
  listOf,
  marksOf,
  mePackages,
  originName,
  qualified,
  quiet,
  refusalText,
  removalWords,
  removeCommand,
  PART_OF_SYSTEM,
  systemOnly,
  titleOf,
} from "../kit/words.js";

const LIST_FIELDS = ["network", "inputs", "outputs"];

function namesIn(value) {
  if (!value || value === "none") return [];
  return String(value).split(", ").filter(Boolean);
}

// The home page a recipe names, as a link only when it is http or https; it
// comes from outside and may be anything. The link says its own address, cut
// when it is long, and where the host must open it, it asks first.
function homepageLink(address) {
  let url;
  try {
    url = new URL(String(address));
  } catch {
    return null;
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") return null;
  const shown = openAddress ? cut(`${url.host}${url.pathname === "/" ? "" : url.pathname}`, 60) : url.hostname;
  const link = el("a", { class: "l", href: url.href, rel: "noreferrer noopener", target: "_blank", title: url.href }, shown);
  if (!openAddress) return link;
  link.addEventListener("click", async (event) => {
    event.preventDefault();
    let opened = false;
    try {
      opened = Boolean(await openAddress(url.href));
    } catch {
      opened = false;
    }
    if (!opened) link.textContent = `${shown} (your host did not open it: ${cut(url.href, 120)})`;
  });
  return [link, says.linkNote];
}

function hostOf(address) {
  const match = String(address || "").match(/^(?:[a-z][a-z0-9+.-]*:\/\/)?(?:[^@/]+@)?([^/:?#]+)/i);
  return match ? match[1] : String(address || "");
}

function endpointText(endpoint) {
  const text = String(endpoint || "");
  const colon = text.lastIndexOf(":");
  if (colon < 0) return text;
  const port = text.slice(colon + 1);
  return port === "443" ? text.slice(0, colon) : `${text.slice(0, colon)} (port ${port})`;
}

function endpointsText(endpoints) {
  return (endpoints || []).map(endpointText).join(", ");
}

function pinWords(source) {
  if (source.commit) return `pinned to commit ${String(source.commit).slice(0, 10)}`;
  if (source.checksum_from === "publisher") return "checked against the checksum the project publishes";
  if (source.checksum_from === "signature") return "checked against the project's signature";
  return "checked against a checksum the recipe's author took at first download";
}

// What the person did on this page, kept while it is read again and dropped
// when another program is opened or the person signs out: the upstream answers
// they asked for, the place chosen for Install, the keep option, the open steps,
// the recipe's file and a question that is open.
const upstreamAnswers = new Map();
let seen = null;
let chosenPlace = null;
let keepChoice = null;
let openSteps = false;
let code = null;
let codeProblem = "";
let asking = null;

function forgetView() {
  upstreamAnswers.clear();
  seen = null;
  chosenPlace = null;
  keepChoice = null;
  openSteps = false;
  code = null;
  codeProblem = "";
  asking = null;
}

export const page = {
  path: "/program",

  async read(params) {
    const name = params.name;
    if (!name) throw new Error("No program was named.");
    if (name !== seen) {
      forgetView();
      seen = name;
    }
    const options = { auto: params.auto };
    const listAnswer = await ask("recipe.list", {}, options);
    const [places, state] = await Promise.all([readPlaces(options), quiet(ask("recipe.state", { name }, options))]);
    return { name, list: listAnswer, ...places, state };
  },

  draw(data) {
    const name = data.name;
    const recipe = (data.list.recipes || []).find((each) => each.name === name) || null;
    const origins = data.list.sources || [];

    const places = placesOf(data.everyone);

    const findIn = (packages) => (packages || []).find((item) => item.name === name);
    const meItem = findIn(mePackages(data.me));
    const hereItem = findIn(places.here);
    const nextItem = findIn(places.next);
    const held = [];
    if (meItem) held.push({ place: "me", item: meItem });
    if (hereItem) held.push({ place: "here", item: hereItem });
    if (nextItem) held.push({ place: "next", item: nextItem });

    // What Recipe says can be updated: a mark is kept only for software that is
    // active now, and it belongs to that item.
    const marks = marksOf(data, places);
    const meUpdate = marks.me.find((update) => update.name === name) || null;
    const systemUpdate = marks.everyone ? marks.everyone.find((update) => update.name === name) || null : null;

    const updateOf = (place) => {
      if (place === "me") return meUpdate;
      if (place === "here") return hereItem ? systemUpdate : null;
      return null;
    };

    const originOf = (source) => origins.find((each) => each.name === source) || null;

    // What Recipe is given: SOURCE:NAME, so two sources with one name cannot be confused.
    const named = qualified(data.list, name);

    // Software of the system itself: never "for me".
    const onlySystem = systemOnly(data.list.recipes || []).has(name);

    const freePlaces = () => {
      const free = [];
      if (!meItem && !onlySystem) free.push("me");
      if (!places.onePlace && !hereItem && !nextItem) free.push("everyone");
      return free;
    };

    // What else needs this program, in the place a change for everyone goes into.
    const neededBy = () => places.target
      .filter((item) => item.name !== name && !item.base && Array.isArray(item.dependencies) && item.dependencies.includes(name))
      .map((item) => titleOf((data.list.recipes || []).find((each) => each.name === item.name)) || item.name)
      .sort();

    const sameAsBefore = "What it may use is the same as before: the update asks for nothing new.";
    // The person's own store, as `recipe state NAME --json` says it. Its
    // `on_disk` is the only place a download with nothing installed shows up.
    const personState = data.state || {};
    const changesWords = (update) => {
      if (!update) return "";
      if (!Array.isArray(update.changes)) {
        const reason = (data.updatesEveryone && data.updatesEveryone.unknown_changes || []).find((one) => one.name === name);
        return `What the newer recipe may use is not known. ${reason ? reason.reason : "Recipe has no record of what the installed recipe asked for."}`;
      }
      if (!update.changes.length) return sameAsBefore;
      const parts = [];
      for (const change of update.changes) {
        const title = changeTitle(change);
        parts.push(`${title}: ${changeWords(change)}`);
      }
      return `What it may use changes: ${parts.join(" ")}`;
    };

    const keepArg = (place) => (place === "me" && keepChoice !== null ? keepChoice : undefined);

    const shownName = () => titleOf(recipe) || name;
    const runInstall = (place) => startRun("recipe.install", { place, name: named, keep: keepArg(place) }, `Install ${shownName()}?`);
    const runUpdate = (place) => startRun("recipe.update", { place, names: [named], keep: keepArg(place) }, `Update ${shownName()}?`);
    const runStep = (thePlace, step) => {
      if (step === "download") return startRun("recipe.download", { name: named });
      if (step === "build") return startRun("recipe.build", { name: named, keep: keepArg(thePlace) });
      return startRun("recipe.install", { place: thePlace, name: named, keep: keepArg(thePlace) });
    };
    const runCleanup = (what) => startRun("recipe.cleanup", what ? { name: named, what } : { name: named });
    const runRemoveOnly = (place) => startRun("recipe.remove", { place: place === "me" ? "me" : "everyone", name, only_program: true });

    const checkUpstream = async () => {
      try {
        const answer = await ask("recipe.upstream", { names: [named] }, { auto: false });
        upstreamAnswers.set(name, (answer && answer.upstream) || []);
        show();
      } catch (error) {
        flash(refusalText(error));
      }
    };

    const readRecipe = async () => {
      let answer = null;
      let problem = "";
      try {
        answer = await ask("recipe.read", { name: named }, { auto: false });
      } catch (error) {
        problem = refusalText(error);
      }
      // Another program was opened while this one's recipe was on the way.
      if (seen !== name) return;
      code = answer;
      codeProblem = problem;
      show();
    };

    const cleanupCommand = `recipe cleanup ${named} --machine-events --stop-on-stdin-close`;

    const placeSentence = (place) =>
      place === "me"
        ? "For me: into your own folder. It works at once, for you only. No password."
        : places.put(onlySystem);

    const askRemove = async (place, version) => {
      if (says.hostAsks) {
        await startRun("recipe.remove", { place: place === "me" ? "me" : "everyone", name }, `Remove ${shownName()}?`);
        return;
      }
      asking = { place, version, admin: place === "me" ? "" : await adminLine() };
      show();
    };

    const render = () => {
      if (asking && asking.cleanup) {
        return stack(
          before({
            title: `Remove what is left of ${titleOf(recipe) || name}?`,
            happens: "Nothing of it is installed. Whatever is left of its downloads and build is removed.",
            command: cleanupCommand,
            go: "Remove what is left",
            onGo: async () => {
              if (!(await runCleanup(""))) {
                asking = null;
                show();
              }
            },
            onCancel: () => {
              asking = null;
              show();
            },
          }));
      }
      if (asking) {
        const placeArg = asking.place === "me" ? "me" : "everyone";
        return stack(
          before({
            title: `Remove ${titleOf(recipe) || name}${asking.version ? ` ${asking.version}` : ""}?`,
            happens: [...removalWords(name, recipe, asking.place, places), asking.admin],
            command: removeCommand(name, asking.place),
            go: `Remove ${titleOf(recipe) || name}`,
            onGo: async () => {
              if (!(await startRun("recipe.remove", { place: placeArg, name }))) {
                asking = null;
                show();
              }
            },
            onCancel: () => {
              asking = null;
              show();
            },
          }));
      }
      return renderPage();
    };

    const whereItIs = () => {
      const body = panel("Where it is", {});
      const rows = [];
      for (const place of ["here", "next", "me"]) {
        if (place === "next" && !nextItem) continue;
        if (place === "me" && !meItem && onlySystem) continue;
        const item = place === "me" ? meItem : place === "here" ? hereItem : nextItem;
        let value;
        if (!item) {
          value = "Not installed";
        } else {
          const parts = [`Version ${item.version}`];
          const when = place === "me" ? item.installed_on : installedOn(item, data);
          if (when) parts.push(`installed on ${day(when)}`);
          if (item.size_bytes) parts.push(bytes(item.size_bytes));
          if (places.when(place)) parts.push(places.when(place));
          value = parts.join(" · ");
          const sentences = [];
          if (place !== "me") {
            const needed = neededBy();
            if (needed.length) sentences.push(`Needed by: ${needed.join(", ")}.`);
          }
          if (sentences.length) value += `. ${sentences.join(" ")}`;
        }
        rows.push([places.label(place), value]);
      }
      body.append(facts(rows));
      return body;
    };

    const whatItMayUse = () => {
      const needs = (recipe && recipe.needs) || {};
      const body = panel("What it may use", {},
        el("p", { class: "dim" }, says.use));
      const rows = [];
      // A host the newer recipe adds is marked, as the warning above names it.
      const fresh = [meUpdate, systemUpdate]
        .flatMap((update) => (update && update.changes) || [])
        .filter((change) => change.field === "network")
        .flatMap((change) => namesIn(change.after).filter((each) => !namesIn(change.before).includes(each)));
      const network = [];
      (needs.network || []).forEach((each, index) => {
        if (index) network.push(", ");
        network.push(fresh.includes(each) ? el("span", { class: "warn" }, endpointText(each)) : endpointText(each));
      });
      rows.push(["Network", needs.network && needs.network.length ? [...network, ". Nothing else."] : "none"]);
      if (needs.network_max_bytes) rows.push(["Download", `up to ${bytes(needs.network_max_bytes)}`]);
      if (needs.memory_mib) rows.push(["Memory", `up to ${bytes(needs.memory_mib * 1048576)}`]);
      if (!says.compactUse) rows.push(["Disk", needs.storage_max_bytes ? `up to ${bytes(needs.storage_max_bytes)} while it builds` : "the standard limit"]);
      if (needs.timeout_secs) rows.push(["Time", `up to ${timeWords(needs.timeout_secs)}`]);
      if (says.compactUse && recipe && recipe.runs_in) {
        rows.push(["Runs", recipe.runs_in === "ginux" ? "programs while it installs, in Ginux" : "no program while it installs"]);
      }
      rows.push(["Your files", says.compactUse ? "none" : "none while it is built"]);
      body.append(facts(rows));
      return body;
    };

    const whatComesWithIt = () => {
      const about = (recipe && recipe.about) || {};
      const body = panel("What comes with it", {});
      const rows = [];
      const adds = addsWords();
      rows.push(["It adds", adds || "its files only"]);
      if (about.after_install === "restart") rows.push(["Afterwards", "The computer must be restarted."]);
      else if (about.after_install === "log-in-again") rows.push(["Afterwards", "You must log in again."]);
      if ((recipe && recipe.deps || []).length) {
        rows.push(["Needs", `${shownNames(recipe.deps)}, ${says.needed}`]);
      }
      const buildOnly = (recipe && recipe.build_deps || []).filter((each) => !(recipe.deps || []).includes(each));
      if (buildOnly.length) rows.push(["To build it", shownNames(buildOnly)]);
      const keeps = listOf(about.keeps);
      if (keeps.length) {
        rows.push(["It keeps", `its settings in ${keeps.join(", ")}. They stay when it is removed.`]);
      }
      if (about.license) {
        const proprietary = /^proprietary/i.test(String(about.license));
        rows.push(["Licence", proprietary ? `${about.license} (proprietary, not free software)` : about.license]);
      }
      if (about.homepage) {
        rows.push(["Home page", homepageLink(about.homepage) || cut(String(about.homepage), 120)]);
      }
      if (about.details) rows.push(["About", cut(about.details, 800)]);
      if (!recipe || (!about.details && !about.homepage && !about.license)) {
        rows.push(["About", "This recipe says nothing about itself yet."]);
      }
      body.append(facts(rows));
      return body;
    };

    const shownNames = (names) => (names || [])
      .map((each) => {
        const found = (data.list.recipes || []).find((item) => item.name === each);
        return found ? titleOf(found) : each;
      })
      .join(", ");

    const addsWords = () => {
      const about = (recipe && recipe.about) || {};
      const adds = about.adds && typeof about.adds === "object" ? about.adds : {};
      const menu = listOf(adds.menu);
      const programs = listOf(adds.programs);
      const parts = [];
      if (menu.length) parts.push(`the menu entry ${menu.join(", ")}`);
      if (programs.length === 1) parts.push(`the program ${programs[0]}`);
      else if (programs.length > 1) parts.push(`the programs ${programs.join(", ")}`);
      return parts.join(" and ");
    };

    const fetchSentence = () => {
      const sources = Object.entries((recipe && recipe.sources) || {});
      if (!sources.length) {
        return (recipe && recipe.needs && (recipe.needs.network || []).length)
          ? "Fetches over the network, from the hosts listed beside this and no others."
          : "Nothing is fetched from the network.";
      }
      const parts = sources.map(([, source]) => `from ${hostOf(source.git || source.url)}, ${pinWords(source)}`);
      return `Gets the source ${parts.join("; and ")}.`;
    };

    const buildSentence = () => {
      if (!(recipe && (recipe.steps || []).includes("build"))) return "The recipe has no build step.";
      let sentence = "Runs the recipe's build step on this computer, inside the sandbox. It sees none of your files.";
      const only = (recipe.build_deps || []).filter((each) => !(recipe.deps || []).includes(each));
      if (only.length) sentence += ` Builds first: ${shownNames(only)}.`;
      return sentence;
    };

    const onDisk = () => {
      const disk = (meItem && meItem.on_disk) || personState.on_disk || {};
      return Number(disk.downloads || 0) + Number(disk.build || 0) + Number(disk.unfinished || 0);
    };

    const diskParts = () => {
      const disk = (meItem && meItem.on_disk) || personState.on_disk || {};
      const parts = [];
      if (disk.downloads) parts.push(`downloads ${bytes(disk.downloads)}`);
      if (disk.build) parts.push(`build ${bytes(disk.build)}`);
      if (disk.unfinished) parts.push(`unfinished run ${bytes(disk.unfinished)}`);
      return parts;
    };

    const statePanel = () => {
      const body = panel("State", {});
      const version = recipe ? recipe.installed_version : null;
      let now;
      const storeState = personState.state; // "none", "downloaded", "built" or "installed" in the person's store
      if (held.length === 1) {
        now = `Installed, version ${held[0].item.version}.`;
      } else if (held.length > 1 && held.every((each) => each.item.version === held[0].item.version)) {
        now = `Installed, version ${held[0].item.version}.`;
      } else if (held.length > 1) {
        now = `Installed in ${held.length} places: ${held.map((each) => `${places.label(each.place).toLowerCase()} ${each.item.version}`).join(", ")}.`;
      } else if (storeState === "downloaded") {
        now = "Downloaded. Not built or installed.";
      } else if (storeState === "built") {
        now = "Built. Not installed.";
      } else if (storeState === "installed" || recipe.state === "installed") {
        const found = version || personState.installed_version;
        now = found ? `Installed, version ${found}.` : "Installed.";
      } else {
        now = onDisk() > 0
          ? "Nothing is installed. Part of its downloads or an unfinished run is here."
          : "Nothing of it is here.";
      }
      body.append(el("p", {}, now));
      const parts = diskParts();
      if (parts.length) body.append(el("p", { class: "dim" }, `On disk beside the installed files: ${parts.join(", ")}.`));
      for (const each of held) {
        const update = updateOf(each.place);
        if (!update) continue;
        const what = update.reason === "recipe"
          ? `the recipe has changed for the installed version ${each.item.version}`
          : `the recipe installs ${update.to}, the installed version is ${each.item.version}`;
        body.append(el("p", {}, `Update: ${what}.${places.change(each.place)}`));
      }
      if (meItem && (meItem.hidden || []).length) {
        body.append(el("p", { class: "warn" },
          `Its commands come before ${meItem.hidden.map((each) => each.hidden).join(", ")} on your PATH. Run the full path for the system one.`));
      }
      for (const each of held) {
        if (each.place === "me" || each.item.base) continue;
        const needed = neededBy();
        if (needed.length) {
          body.append(el("p", { class: "dim" },
            `Needed by ${needed.join(", ")}, so it cannot be removed while they are installed. Remove those first.`));
        }
      }

      // "Newer upstream" is its own mark, never mixed with "Update".
      const answers = upstreamAnswers.get(name);
      const upstream = answers ? answers.find((item) => item.name === name) : null;
      if (upstream && upstream.error) {
        body.append(el("p", { class: "dim" }, `Upstream could not be asked about this one: ${upstream.error}`));
      } else if (upstream && upstream.newer) {
        const recipeVersion = upstream.recipe_version || (recipe && recipe.version) || "";
        body.append(el("p", { class: "warn" },
          el("strong", {}, `Newer upstream: upstream has ${upstream.latest}, this recipe installs ${recipeVersion}`)));
        body.append(el("p", { class: "dim" },
          "Nothing to press here. Recipe never changes a recipe: the recipe has to be updated by hand, or by your own agent in your own window."));
        const issue = `The recipe for ${name} installs ${recipeVersion}, but upstream has ${upstream.latest}.`;
        const issueFacts = [
          `The recipe installs version ${recipeVersion}.`,
          `Upstream has version ${upstream.latest}.`,
        ];
        if (held.length) issueFacts.push(`Installed here: ${held[0].item.version}.`);
        if (upstream.how) issueFacts.push(`How Recipe asked upstream: ${upstream.how}.`);
        if (recipe && recipe.path) issueFacts.push(`The recipe file: ${recipe.path}`);
        issueFacts.push("Recipe pins one version and its checksum; changing the version means changing the pin and the checksum.");
        const text = `The issue:\n${issue}\n\nThe facts:\n- ${issueFacts.join("\n- ")}\n`;
        body.append(el("div", { class: "row" }, copyForAgent(() => text)));
      }

      const declared = Boolean(recipe && recipe.upstream);
      if (declared) {
        const row = el("div", { class: "row" },
          button("Check for updates", {
            onPress: checkUpstream,
          }));
        if (upstream && !upstream.error && !upstream.newer) {
          const version = upstream.recipe_version || (recipe && recipe.version) || "";
          row.append(el("span", { class: "dim" }, `Upstream has nothing newer than ${version}.`));
        }
        body.append(row);
      } else {
        body.append(el("p", { class: "dim" }, "This recipe does not say where its newest version is, so Recipe cannot look for one."));
      }
      return body;
    };

    const recipePanel = () => {
      const origin = originOf(recipe && recipe.source);
      const baseName = recipe && recipe.path ? String(recipe.path).split("/").pop() : "";
      const head = el("div", { class: "row", style: "flex-wrap:nowrap;align-items:flex-start" },
        el("div", { class: "row", style: "flex:1 1 auto;min-width:0" },
          el("h2", {}, "The recipe"),
          baseName ? el("span", { class: "m" }, baseName) : "",
          origin ? el("span", { class: "dim" }, `from ${originName(origin)}`) : ""),
        button("Read it", { onPress: readRecipe }));
      return el("section", { class: "panel" }, head,
        el("div", { class: "row" },
          el("button", { class: "l", type: "button", onPress: () => { openSteps = !openSteps; show(); } },
            openSteps ? "One step at a time ‹" : "One step at a time ›")));
    };

    const stepRow = (title, sentence, buttons) => el("div", { class: "row", style: "justify-content:space-between;align-items:flex-start" },
      el("div", {}, el("strong", {}, title), el("small", { class: "dim" }, sentence)),
      el("div", { class: "row" }, ...buttons));

    const stepsPanel = () => {
      const disk = (meItem && meItem.on_disk) || personState.on_disk || {};
      const rawPlace = held.length ? held[0].place : freePlaces()[0] || "everyone";
      const stepPlace = rawPlace === "me" ? "me" : "everyone";
      const rows = [];
      const notes = (recipe && recipe.about && recipe.about.steps) || {};
      const note = (step) => (notes[step] ? ` The author's note: ${notes[step]}` : "");
      if ((recipe.steps || []).includes("download")) {
        rows.push(stepRow("Download",
          `${fetchSentence()} Holds ${bytes(disk.downloads || 0)} on disk.${note("download")}`,
          [button("Download", { onPress: () => runStep(stepPlace, "download") }),
           button("Remove the download", { off: !disk.downloads, onPress: () => runCleanup("downloads") })]));
      }
      if ((recipe.steps || []).includes("build")) {
        const heldBuild = Number(disk.build || 0) + Number(disk.unfinished || 0);
        rows.push(stepRow("Build",
          `${buildSentence()} Holds ${bytes(heldBuild)} on disk.${note("build")}`,
          [button("Build", { onPress: () => runStep(stepPlace, "build") }),
           button("Remove the build", { off: !heldBuild, onPress: () => runCleanup("build") })]));
      }
      const installSteps = addsWords();
      const installSentence = `${installSteps ? `Adds ${installSteps}.` : "Puts its files in place."}${(recipe.about && recipe.about.after_install === "restart") ? " The computer must be restarted afterwards." : (recipe.about && recipe.about.after_install === "log-in-again") ? " You must log in again afterwards." : ""}`;
      const removable = held.length && !held[0].item.base && !held[0].item.part_of_system && (held[0].place === "me" || !neededBy().length);
      rows.push(stepRow("Install",
        `${installSentence}${held.length ? ` Holds ${bytes(held[0].item.size_bytes || 0)} on disk.` : ""}${note("install")}`,
        [button("Install", { onPress: () => runStep(stepPlace, "install") }),
         button("Remove only the program", { off: !removable, onPress: () => runRemoveOnly(held[0].place) })]));
      rows.push(stepRow("Clean up",
        `Deletes its downloads and build material. The installed program stays. Holds ${bytes(onDisk())} on disk.`,
        [button("Clean up", { off: onDisk() === 0, onPress: () => runCleanup("") })]));

      const body = panel("One step at a time", {});
      if (!places.onePlace) {
        body.append(el("p", { class: "dim" }, "Download, Build and Clean up work in your own store: Recipe does not yet do these steps for everyone from here."));
      }
      for (const row of rows) body.append(row);
      const box = el("input", {
        type: "checkbox",
        onChange: (event) => {
          keepChoice = event.target.checked;
        },
      });
      box.checked = keepChoice === null ? Boolean(recipe.keep) : keepChoice;
      body.append(el("label", { class: "row" }, box, "Keep downloads and build after installing"));
      body.append(el("p", { class: "dim" }, "Off: an install deletes them when it is done. On: they stay, and Storage lists them as kept."));
      return body;
    };

    const codePanel = () => {
      if (code === null && !codeProblem) return null;
      const origin = originOf(recipe && recipe.source);
      return panel("The recipe", {},
        codeProblem ? el("p", {}, codeProblem) : "",
        el("p", { class: "dim" }, origin ? `From ${originName(origin)}. ` : "",
          "This is the file Recipe runs for it. You can read it here; it cannot be changed from this window."),
        el("pre", { class: "code", tabindex: "0", "aria-label": "The recipe" }, cut(code || "", 12000)),
        el("div", { class: "row" }, button("Close", { onPress: () => { code = null; codeProblem = ""; show(); } })));
    };

    const header = () => {
      const origin = originOf(recipe.source);
      const line = [`Version ${recipe.version} in the recipe`];
      if (recipe.about && recipe.about.category) line.push(categoryTitle(recipe.about.category));
      if (origin) line.push(cut(`from ${originName(origin)}${says.originNote(origin)}`, 160));
      const prose = el("div", { style: "flex: 1 1 360px" },
        el("h1", {}, cut(titleOf(recipe), 80)),
        el("p", {}, cut(recipe.description || "", 300)),
        el("p", { class: "dim" }, line.join(" · ")));
      if (recipe.about && /^proprietary/i.test(String(recipe.about.license || ""))) {
        prose.append(el("p", { class: "warn" }, `Proprietary software. Its licence: ${recipe.about.license}.`));
      }
      if (!runsHere(recipe)) {
        prose.append(el("p", {}, cut(`${says.unavailable} ${unrunnable(recipe)}`.trim(), 400)));
      }

      const free = freePlaces();
      const available = runsHere(recipe);
      const actions = el("div", { class: "row" });

      let chosen = chosenPlace;
      if (!chosen || !free.includes(chosen)) chosen = free[0] || null;
      chosenPlace = chosen;

      for (const each of held) {
        if (each.item.base) continue;
        const update = updateOf(each.place);
        if (!update) continue;
        const where = places.where(each.place);
        const label = held.length > 1 || each.place !== "me" ? `Update ${where}` : "Update";
        actions.append(button(label, { main: true, onPress: () => runUpdate(each.place === "me" ? "me" : "everyone") }));
      }

      if (available && free.length) {
        if (free.length > 1) {
          const select = el("select", {
            class: "f",
            "aria-label": "Where Install puts it",
            onChange: (event) => {
              chosenPlace = event.target.value;
              show();
            },
          });
          for (const place of free) {
            select.append(el("option", { value: place }, place === "me" ? "For me" : "For everyone"));
          }
          select.value = chosen;
          actions.append(select);
        }
        actions.append(button(held.length && free.length === 1 ? `Install ${free[0] === "me" ? "for me" : "for everyone"}` : "Install", { main: true, onPress: () => runInstall(chosen) }));
      }

      for (const each of held) {
        if (each.item.base || each.item.part_of_system) continue;
        const blockers = each.place === "me" ? [] : neededBy();
        if (blockers.length) continue;
        const where = places.where(each.place);
        actions.append(button(`Remove${held.length > 1 ? ` ${where}` : says.hostAsks ? "" : "…"}`, {
          onPress: () => askRemove(each.place, each.item.version),
        }));
      }
      if (!held.length && recipe.state && recipe.state !== "none") {
        actions.append(button("Remove", {
          onPress: () => {
            if (says.hostAsks) return startRun("recipe.cleanup", { name: named }, `Remove what is left of ${shownName()}?`);
            asking = { cleanup: true };
            show();
          },
        }));
      }

      let note = free.length && available ? says.installNote : "Update starts at once";
      if (says.hostAsks && !(free.length && available)) note = says.installNote;
      if (!available && !held.length) note = says.unavailable.replace(/\.$/, "");
      else if (held.length && !held.some((each) => updateOf(each.place))) note = "Installed";

      const column = el("div", { class: "side" },
        actions,
        el("span", { class: "dim" }, note));

      return el("div", { class: "hd", style: "align-items:flex-start;gap:16px" },
        el("span", { class: "tile big", "aria-hidden": "true" }, titleOf(recipe).slice(0, 1).toLowerCase()),
        prose,
        column);
    };

    const renderPage = () => {
      if (!recipe) return receipt();

      const root = stack(notice());
      root.append(el("a", { class: "back", href: "#/browse" }, "‹ All software"));
      root.append(header());

      const free = freePlaces();
      if (!places.onePlace && free.length && runsHere(recipe) && chosenPlace) {
        root.append(el("p", { class: "dim" }, placeSentence(chosenPlace)));
      }

      for (const each of held) {
        const update = updateOf(each.place);
        if (!update) continue;
        const words = changesWords(update);
        root.append(el("p", { class: words === sameAsBefore ? "dim" : "warn" }, words));
      }

      root.append(el("div", { class: "wide" },
        stack(statePanel(), places.onePlace ? null : whereItIs(), whatItMayUse()),
        stack(whatComesWithIt(), recipePanel())));
      if (openSteps) root.append(stepsPanel());
      const shownCode = codePanel();
      if (shownCode) root.append(shownCode);
      return root;
    };

    // Installed software outlives its recipe: what its receipt says, and Remove.
    const receipt = () => {
      const root = stack(notice());
      if (!held.length) {
        root.append(el("a", { class: "back", href: "#/browse" }, "‹ All software"));
        root.append(panel(`There is no program called ${name}`, { tone: "wrong" },
          el("p", {}, "No recipe in the added sources has this name, and nothing installed has it. Browse lists the recipes in those sources — a missing program can get a recipe written for it (see Sources)."),
          el("a", { class: "b", href: "#/browse" }, "Browse the recipes")));
        return root;
      }
      root.append(el("a", { class: "back", href: "#/installed" }, "‹ Installed"));
      root.append(el("div", { class: "hd", style: "align-items:flex-start;gap:16px" },
        el("span", { class: "tile big", "aria-hidden": "true" }, name.slice(0, 1).toLowerCase()),
        el("div", { style: "flex:1 1 360px" },
          el("h1", {}, name),
          el("p", {}, `${held[0].item.part_of_system ? PART_OF_SYSTEM : "Its recipe is gone: no recipe for it is in the collection or in the added sources any more — add the folder or source it came from to update it."} This page says what its receipt says.`),
          el("p", { class: "dim" }, held.length ? `Version ${held[0].item.version}` : ""))));
      if (!places.onePlace) root.append(whereItIs());

      for (const each of held) {
        if (each.item.base) continue;
        const body = panel(held.length > 1 ? `What its receipt says (${places.label(each.place).toLowerCase()})` : "What its receipt says", {});
        const rows = [["Name", each.item.name], ["Version", each.item.version]];
        if (each.item.installed_on) rows.push(["Installed on", day(each.item.installed_on)]);
        if (each.item.size_bytes) rows.push(["Size", bytes(each.item.size_bytes)]);
        rows.push(["It came from", each.item.source
          ? `The source ${originName(originOf(each.item.source)) || each.item.source}${each.item.commit ? `, at commit ${each.item.commit}` : ""}`
          : "The receipt names no source: Recipe records one only for a recipe fetched from a remote source."]);
        if (each.item.recipe) rows.push(["Its recipe file", each.item.recipe]);
        body.append(facts(rows));
        root.append(body);
      }

      const actions = el("div", { class: "row" });
      for (const each of held) {
        if (each.item.base || each.item.part_of_system) continue;
        actions.append(button("Remove…", { onPress: () => askRemove(each.place, each.item.version) }));
      }
      if (!held[0].item.part_of_system) root.append(panel("Remove", {}, el("p", { class: "dim" }, "The program is removed; its recipe is not needed for that."), actions));
      return root;
    };

    // One element holds the page: drawing it again keeps the handlers working.
    const host = stack();
    const show = () => {
      host.replaceChildren(render());
    };
    show();
    return host;
  },

  // A question that is open is not taken away by a read of the page's own.
  holds() {
    return asking !== null;
  },

  leave() {
    asking = null;
    clearNotice();
  },

  // Nothing of one person is left for the next.
  forget() {
    forgetView();
    clearNotice();
  },
};

function timeWords(seconds) {
  const count = Number(seconds) || 0;
  if (count >= 120) {
    const minutes = Math.floor(count / 60);
    return `${minutes} ${minutes === 1 ? "minute" : "minutes"}`;
  }
  return `${count} ${count === 1 ? "second" : "seconds"}`;
}

function changeTitle(change) {
  const titles = {
    network: "Network",
    network_max_bytes: "Download",
    inputs: "Reads",
    outputs: "Writes",
    memory_mib: "Memory",
    storage_max_objects: "Files while it runs",
    storage_max_bytes: "Disk while it runs",
    timeout_secs: "Time",
  };
  return titles[change.field] || change.field;
}

function changeWords(change) {
  if (!LIST_FIELDS.includes(change.field)) {
    const how = change.kind === "raised" ? "more than before" : change.kind === "lowered" ? "less than before" : "changed";
    return `${amount(change.before)} → ${amount(change.after)} (${how})`;
  }
  const network = change.field === "network";
  const format = (names) => (network ? endpointsText(names) : names.join(", "));
  const before = namesIn(change.before);
  const after = namesIn(change.after);
  const parts = [];
  const added = after.filter((each) => !before.includes(each));
  const removed = before.filter((each) => !after.includes(each));
  const stays = before.filter((each) => after.includes(each));
  if (network && added.length && !removed.length) return `it may now also reach ${format(added)}.`;
  if (added.length) parts.push(`New: ${format(added)}.`);
  if (removed.length) parts.push(`No longer: ${format(removed)}.`);
  if (stays.length) parts.push(`As before: ${format(stays)}.`);
  return parts.join(" ");
}

function amount(value) {
  const text = String(value || "");
  const space = text.indexOf(" ");
  const number = Number(text.slice(0, space));
  const unit = text.slice(space + 1);
  if (space < 0 || !Number.isFinite(number)) return text;
  if (unit === "bytes") return bytes(number);
  if (unit === "MiB") return bytes(number * 1048576);
  if (unit === "s") return timeWords(number);
  if (unit === "objects") return counted(number, "file", "files");
  return text;
}
