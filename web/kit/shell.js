// What is different here from the other program that shows these pages: all
// software is in one place, this container, the account is not an
// administrator, and a change is asked about by the host, not by a page.
// recweb has a file of the same name and the same exports.
//
// Nothing outside this file asks which program it is: the shared pages and the
// kit read what they need from here, and from `hello` for a name.

import { ask } from "../api.js";
import { openLink, sendMessage } from "../host.js";
import { unavailableLine } from "./words.js";

// What a person is told about the password before a change.
export const adminLine = async () => "No password is asked.";

// The installed software and its updates. There is nothing "for everyone".
export async function readPlaces(options) {
  const [me, updatesMe] = await Promise.all([
    ask("recipe.installed", { place: "me" }, options),
    ask("recipe.updates", { place: "me" }, options),
  ]);
  return { me, updatesMe, everyone: null, updatesEveryone: null, historyEveryone: null };
}

// The name of the base system, for the line under the list of what is installed.
export async function systemName(options) {
  try {
    const about = await ask("container.about", {}, options);
    return String((about && about.system) || "");
  } catch {
    return "";
  }
}

// The words of the two places the pages know: only "me" exists here.
export function placesOf() {
  return {
    onePlace: true,
    here: [],
    next: [],
    target: [],
    label: () => "In this container",
    where: () => "in this container",
    title: () => "In this container",
    when: () => "",
    about: () => "",
    change: () => "",
    put: () => "Into this container.",
    takenOut: () => "It is taken out of this container.",
    afterwards: () => "",
    more: () => "",
    nextShort: "",
    baseAbout: "",
    basePage: "/overview",
    notDone: () => [],
  };
}

// A source gives itself its title, so any source can call itself "LevitateOS
// recipes". One that is not LevitateOS's is shown with where it really is.
const LEVITATE = "https://raw.githubusercontent.com/LevitateOS/recipes/{rev}/{path}";
const originNote = (origin) => {
  if (!origin || origin.name === "local" || (origin.files === LEVITATE && origin.branch === "master")) return "";
  const where = origin.kind === "folder" ? origin.path : String(origin.files || "").replace(/^https:\/\//, "").replace(/\/?\{.*$/, "");
  return where ? ` (${where})` : "";
};

// The sentences and switches where the two programs' pages differ. Every key is
// in recweb's file too.
export const says = {
  // The host asks the person before a change; the page only starts it.
  hostAsks: true,
  browseTitle: "Software for this container",
  // Browse lists what runs here and offers the rest with the reason for each.
  onlyRunnable: true,
  // Browse shows the source filter only when there is a choice.
  loneSource: false,
  originNote,
  header: "Each one is installed from a recipe you can read.",
  use: "While it installs. It does not limit the program afterwards.",
  compactUse: true,
  commandInHead: false,
  // What becomes of the recipes a program needs.
  needed: "whose recipes run too when it is installed",
  unavailable: "Not available in this container.",
  linkNote: ", asks before it opens",
  installNote: "Your chat asks you first.",
  storageTitle: (size) => `Recipe holds ${size} in this container`,
  storageHead: "One line for each kind, with a way to remove it.",
  installedSummary: (programs, size) => `${programs}${size ? `, ${size}` : ""}.`,
  installedGroup: "",
  baseNote: (system) => `The base system${system ? `, ${system},` : ""} changes only with a newer image.`,
  nothingInstalled: "Everything installed here comes from a recipe. Browse shows what there is to install.",
  runWhere: "In this container.",
  sourcesHead: "Where recipes come from. Nothing is installed from a source until you are asked.",
  folderLabel: "A folder in this container",
  folderPlaceholder: "/work/recipes",
  folderNote: "The folder must be one this container can read. Recipe reads its .rhai files, one recipe for each.",
  folderOwn: "A folder in this container, read as it is",
  ownRecipes: false,
};

// Whether this system can run a recipe at all, and the one line that says why
// it cannot: Recipe's own words (`not_runnable_reason`, `account_reason`). A
// recipe whose results have no package is made for a whole system or for other
// recipes: for one account it would run and leave nothing.
const systemPart = (recipe) => {
  const outputs = Object.keys((recipe.needs && recipe.needs.outputs) || {});
  return outputs.length > 0 && !outputs.includes("package");
};
export const runsHere = (recipe) => recipe.runs_here !== false && !recipe.account_reason && !systemPart(recipe);

export function unrunnable(recipe) {
  if (recipe.runs_here === false) return unavailableLine(recipe);
  if (recipe.account_reason) return String(recipe.account_reason).split("\n")[0].trim();
  if (systemPart(recipe)) return "It is made for a whole system or for other recipes.";
  return "";
}

// A command as a person would type it.
export const typed = (command) => command;
export const removeSourceCommand = (name) => `recipe source remove ${name}`;

// Runs: the page to go back to, who speaks, and results of this program's own.
export const changeUnderWay = () => null;
export const wentInto = () => "";
export const wentWhere = () => null;
export const ownBack = () => "";
export const ownSpeaker = () => "";
export const ownResult = () => null;
export const INTERNAL_NOTE = "Finishing";

// A link a stranger's text names opens only after the host has shown its
// address and been told yes. Returns false when the host cannot.
export const openAddress = (address) => openLink(address);

// The sentence for the agent to take over what a page may not do alone, as the
// host's own message, or false where the host does not take it.
export const toAgent = (text) => sendMessage(text);

// Who asked for a run, in a line under its title.
export function runAbout(record) {
  if (!record) return "";
  const by = record.by === "agent" ? "Asked by the agent" : record.by === "page" ? "Started from this page" : "";
  const sure = record.confirmed_by === "person" ? ", confirmed by you" : record.confirmed_by === "host" ? ", confirmed by your host" : "";
  return `${says.runWhere}${by ? ` ${by}${sure}.` : ""}`;
}

// The agent is told once, when a page starts a change (the page's api does it
// in one fixed sentence), so nothing more is said when the run ends.
export const afterRun = () => {};
