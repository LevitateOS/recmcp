// Overview: what this system is, what needs a person, what runs. Only recmcp
// has this page; recweb has its own under the same address. This one is for a
// full system; `pages/overview.js` is the other one.
//
// Every row comes from an operation: system.about, release.known, the runs,
// what Recipe says can be updated and what it did. Nothing is worked out here.
// The two roots and the grant are in the answer of the tool `system`, which
// the agent reads.

import { ask, hello, runs } from "../api.js";
import { el } from "../kit/dom.js";
import { go } from "../kit/frame.js";
import { facts, head, panel, stack } from "../kit/panel.js";
import { notice } from "../kit/before.js";
import { bytes, counted, cut, list, mePackages, quiet, updateAsksMore, unqualified, lately } from "../kit/words.js";

// What is going on in a run, in a line: its stage and how far it is.
function underWay(run) {
  const parts = [];
  if (run.step) parts.push(String(run.step));
  if (Number.isFinite(Number(run.progress)) && run.progress !== null) {
    parts.push(`${Number(run.progress)}% of the download`);
  }
  parts.push(run.by === "agent" ? "Asked by the agent" : run.by === "page" ? "Started from a page" : "");
  return parts.filter(Boolean).join(". ");
}

const row = (title, small, action) =>
  el("div", { class: "r need" }, el("div", {}, el("strong", {}, title), small ? el("small", {}, small) : null), action || null);

const link = (text, where) => el("button", { class: "b", type: "button", onclick: () => go(where) }, text);

const cut80 = (text) => cut(text, 80);

export const page = {
  path: "/overview",

  async read(params) {
    const options = { auto: params.auto };
    const about = await ask("system.about", {}, options);
    const [release, installed, updates, history, seen, me] = await Promise.all([
      quiet(ask("release.known", {}, options)),
      quiet(ask("recipe.installed", { place: "me" }, options)),
      quiet(ask("recipe.updates", { place: "me" }, options)),
      quiet(ask("recipe.history", { place: "me" }, options)),
      quiet(runs()),
      quiet(hello()),
    ]);
    return { about, release, installed, updates, history, seen: seen || [], hello: me || {} };
  },

  draw(data) {
    const about = data.about || {};
    const os = about.os || {};
    const name = cut(about.host || data.hello.container || "This system", 60);
    const programs = mePackages(data.installed);
    const updates = (data.updates && data.updates.updates) || [];
    const going = data.seen.filter((run) => run && run.running);
    const failedUnits = Array.isArray(about.failed) ? about.failed : [];
    // Runs that failed or were cut off, the last one of each name. A command that ends with a number is the agent's to look at.
    const failed = data.seen
      .filter((run, at) => run && run.op !== "command.run" && !run.running
        && (run.state === "failed" || run.state === "cut off"
          || (!run.state && run.end && run.end.code !== undefined && run.end.code !== 0 && run.end.code !== 143
            && !(run.end.code === 23 && String(run.op).startsWith("recab."))))
        && !data.seen.slice(0, at).some((later) => later.title === run.title && !later.running))
      .slice(0, 3);
    const root = stack(notice());

    const system = [os.name, os.version].filter(Boolean).join(" ");
    const sub = [system ? `${cut(system, 60)}.` : "", programs.length
      ? `${counted(programs.length, "program", "programs")} installed for you.` : "Nothing is installed for you from recipes yet."].filter(Boolean).join(" ");
    root.append(head(name, sub));

    // What needs a look first.
    const needs = el("section", { class: "panel rows" }, el("h2", {}, "Needs a look"));
    // Where the release stands, in recupdate's two words; "Up to date" is nothing to look at.
    const say = (data.release && data.release.say) || null;
    const channel = data.release && data.release.check && data.release.check.channel_state;
    if (!say) needs.append(row("Updates of the system", "Whether a newer release exists is not known: recupdate did not say.", null));
    else {
      if (say.computer) needs.append(row(say.computer.title, cut(say.computer.text, 300), null));
      if (say.channel && channel !== "nothing_newer") needs.append(row(say.channel.title, cut(say.channel.text, 300), null));
    }
    if (failedUnits.length) {
      needs.append(row(`${counted(failedUnits.length, "service", "services")} failed`, list(failedUnits.slice(0, 8).map(cut80)), null));
    }
    if (updates.length) {
      const more = updates.filter(updateAsksMore).map((one) => one.name);
      const ready = updates.filter((one) => !updateAsksMore(one)).map((one) => one.name);
      const small = [ready.length ? `${list(ready.map(cut80))} can go at once.` : "",
        more.length ? `${list(more.map(cut80))}${more.length > 1 ? "’s newer recipes ask" : "’s newer recipe asks"} for more.` : ""].filter(Boolean).join(" ");
      needs.append(row(`${counted(updates.length, "program", "programs")} can be updated`, small, link("Show", "/installed")));
    }
    for (const run of failed) {
      const label = run.state === "cut off" ? "was cut off" : "did not work";
      needs.append(row(`${cut(unqualified(run.title) || run.op || run.id, 80)} ${label}`, "Open it to see why.", link("Open", `/run/${run.id}`)));
    }
    if (needs.childNodes.length > 1) root.append(needs);
    else root.append(panel("Needs a look", {}, el("p", { class: "dim" }, "Nothing needs a look.")));

    if (going.length) {
      const body = el("section", { class: "panel rows" }, el("h2", {}, "Runs under way"));
      for (const run of going) {
        const small = underWay(run);
        body.append(row(cut(unqualified(run.title) || run.op || run.id, 100), small, link("Open", `/run/${run.id}`)));
      }
      root.append(body);
    }

    // The system, and what was done last.
    const things = [];
    if (about.kernel) things.push(["Kernel", cut(about.kernel, 60)]);
    if (Number(about.roots) > 0) things.push(["Roots", Number(about.roots) === 2 ? "Two: the running one and a spare" : "One"]);
    if (Number.isFinite(Number(about.uptime_secs))) things.push(["Running for", `${Math.floor(Number(about.uptime_secs) / 3600)} hours`]);
    if (about.memory && Number(about.memory.total) > 0) things.push(["Memory", `${bytes(about.memory.available)} free of ${bytes(about.memory.total)}`]);
    if (programs.length) {
      things.push(["Programs", el("span", { class: "m" }, programs.slice(0, 12).map((one) => cut(one.name, 30)).join(" ")
        + (programs.length > 12 ? ` and ${programs.length - 12} more` : ""))]);
    }
    const left = panel("This system", {}, things.length ? facts(things) : el("p", { class: "dim" }, "The system said nothing about itself."));

    const done = ((data.history && data.history.history) || []).slice().sort((a, b) => (Number(b.at) || 0) - (Number(a.at) || 0)).slice(0, 3);
    const right = panel("Last done", {});
    if (done.length) {
      right.append(facts(done.map((entry) => {
        const verb = entry.what === "remove" ? "Removed" : entry.what === "update" ? "Updated" : "Installed";
        const version = entry.what === "remove" ? entry.from : entry.to;
        return [lately(entry.at), `${verb} ${cut(entry.package, 60)}${version ? ` ${cut(version, 30)}` : ""}`];
      })));
      right.append(el("button", { class: "l", type: "button", style: "align-self:flex-start", onclick: () => go("/storage") }, "All of it"));
    } else {
      right.append(el("p", { class: "dim" }, "Nothing has been done yet."));
    }
    root.append(el("div", { class: "two" }, left, right));
    return root;
  },

  leave() {},
  forget() {},
};
