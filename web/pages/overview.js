// Overview: what this container is, what needs a person, what runs. Only
// recmcp has this page; recweb has its own under the same address.
//
// Every row comes from an operation: container.about, the runs, what Recipe
// says can be updated and what it did. Nothing is worked out here.

import { ask, hello, runs } from "../api.js";
import { el } from "../kit/dom.js";
import { go } from "../kit/frame.js";
import { copyForAgent, facts, head, panel, stack } from "../kit/panel.js";
import { notice } from "../kit/before.js";
import { bytes, counted, cut, list, mePackages, quiet, updateAsksMore, unqualified, lately } from "../kit/words.js";

const IMAGE = "ghcr.io/levitateos/acornoci";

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

export const page = {
  path: "/overview",

  async read(params) {
    const options = { auto: params.auto };
    const about = await ask("container.about", {}, options);
    const [installed, updates, history, seen, me] = await Promise.all([
      quiet(ask("recipe.installed", { place: "me" }, options)),
      quiet(ask("recipe.updates", { place: "me" }, options)),
      quiet(ask("recipe.history", { place: "me" }, options)),
      quiet(runs()),
      quiet(hello()),
    ]);
    return { about, installed, updates, history, seen: seen || [], hello: me || {} };
  },

  draw(data) {
    const about = data.about || {};
    const name = cut(about.name || data.hello.system || "This container", 60);
    const programs = mePackages(data.installed);
    const updates = (data.updates && data.updates.updates) || [];
    const going = data.seen.filter((run) => run && run.running);
    // Runs that failed or were cut off, the last one of each name. A command that ends with a number is the agent's to look at.
    const failed = data.seen
      .filter((run, at) => run && run.op !== "command.run" && !run.running
        && (run.state === "failed" || run.state === "cut off"
          || (!run.state && run.end && run.end.code !== undefined && run.end.code !== 0 && run.end.code !== 143))
        && !data.seen.slice(0, at).some((later) => later.title === run.title && !later.running))
      .slice(0, 3);
    const root = stack(notice());

    const sub = [about.system ? `${cut(about.system, 60)} in a container.` : "A container.", programs.length
      ? `${counted(programs.length, "program", "programs")} installed.` : "Nothing is installed from recipes yet."].join(" ");
    root.append(head(name, sub));

    // What needs a look first.
    const needs = el("section", { class: "panel rows" }, el("h2", {}, "Needs a look"));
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

    // The container, and what was done last.
    const things = [];
    const account = about.account && typeof about.account === "object" ? about.account.name : about.account;
    if (account) things.push(["Account", `${cut(account, 40)}${account === "root" ? "" : ", without root"}`]);
    const folders = about.folders && typeof about.folders === "object" ? about.folders : {};
    const shown = [folders.home, folders.work].filter((one) => typeof one === "string");
    if (shown.length) things.push(["Files", list(shown.map((one) => cut(one, 80)))]);
    if (Number.isFinite(Number(folders.free_bytes))) things.push(["Disk", `${bytes(folders.free_bytes)} free`]);
    if (programs.length) {
      things.push(["Programs", el("span", { class: "m" }, programs.slice(0, 12).map((one) => cut(one.name, 30)).join(" ")
        + (programs.length > 12 ? ` and ${programs.length - 12} more` : ""))]);
    }
    const listening = about.network && Array.isArray(about.network.listening) ? about.network.listening : [];
    if (listening.length) things.push(["Listening", cut(listening.join(", "), 200)]);
    const left = panel("This container", {}, things.length ? facts(things) : el("p", { class: "dim" }, "The container said nothing about itself."));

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

    // What only the person can do: the engine is theirs.
    const image = cut(about.image || IMAGE, 120);
    const host = cut(about.name || data.hello.system || "acornoci", 60);
    const commands = [
      `docker pull ${image}`,
      `docker rm -f ${host}`,
      `docker run -d --init --restart unless-stopped --name ${host} \\`,
      `  --hostname ${host} -v ${host}-home:/var/home/acorn \\`,
      `  ${image} sleep infinity`,
    ];
    root.append(panel("What only you can do", {},
      el("p", { class: "dim" }, "A newer AcornOCI is a newer image. Run these on your computer. Software and files stay in the volume."),
      el("pre", { class: "code", tabindex: "0", "aria-label": "Commands to run on your computer" },
        ...commands.map((line) => el("span", { class: "ln" }, line))),
      el("div", { class: "row" }, copyForAgent(() => `${commands.join("\n")}\n`, "Copy"))));
    return root;
  },

  leave() {},
  forget() {},
};

const cut80 = (text) => cut(text, 80);
