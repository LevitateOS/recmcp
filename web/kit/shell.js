// What is different here from the other program that shows these pages: all
// software is the account's own, in one place, and nobody is an administrator.
// recweb has a file of the same name and the same exports.
//
// This is the least the pages need; its words are brief 8's.

import { ask } from "../api.js";

// What a person is told about the password before a change.
export const adminLine = async () => "No password is asked.";

// The installed software, its updates and nothing for everyone.
export async function readPlaces(options) {
  const [me, updatesMe] = await Promise.all([
    ask("recipe.installed", { place: "me" }, options),
    ask("recipe.updates", { place: "me" }, options),
  ]);
  return { me, updatesMe, everyone: null, updatesEveryone: null, historyEveryone: null };
}

// The name of the base system in the list of what is installed: not listed.
export const systemName = async () => "";

// The places beside "me": none, so most of these are never asked.
export function placesOf() {
  return {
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

export const changeUnderWay = () => null;
export const wentInto = () => "";
export const wentWhere = () => null;

// A command as a person would type it.
export const typed = (command) => command;
export const removeSourceCommand = (name) => `recipe source remove ${name}`;

// Runs: the page to go back to, who speaks, and results of this program's own.
export const ownBack = () => "";
export const ownSpeaker = () => "";
export const ownResult = () => null;
export const INTERNAL_NOTE = "Finishing";
