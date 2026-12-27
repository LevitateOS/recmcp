// Processes: what runs in the container. What the agent left running is on
// top, with a Stop for each; Stop needs no question. A command line is a
// stranger's text: shown as characters, cut where long.

import { ask, stop } from "../api.js";
import { el } from "../kit/dom.js";
import { flash, readAgain } from "../kit/frame.js";
import { button, stack } from "../kit/panel.js";
import { notice } from "../kit/before.js";
import { counted, cut, quiet, refusalText, unqualified } from "../kit/words.js";

// A run the agent or a page started: its title is the command it runs.
function runLine(entry) {
  const who = entry.by === "agent" ? "asked by the agent" : entry.by === "page" ? "started from a page" : "";
  return el("div", { class: "r pr" },
    el("div", { style: "overflow-wrap:anywhere" }, el("strong", { class: "m" }, cut((String(entry.title || "").startsWith("Command:") ? entry.title : unqualified(entry.title)) || entry.run, 200)),
      el("small", {}, `run ${cut(entry.run, 40)}${who ? `, ${who}` : ""}`)),
    el("span", { class: "dim hp" }, ""),
    el("span", { class: "dim hp" }, ""),
    el("span", { class: "end" }, button("Stop", {
      onPress: async () => {
        try {
          await stop(entry.run);
        } catch (error) {
          flash(refusalText(error));
        }
        readAgain();
      },
    })));
}

// Any other process: what it is, who owns it and for how long.
function processLine(entry) {
  const bits = [];
  if (entry.user) bits.push(String(entry.user));
  if (Number.isFinite(Number(entry.age_secs))) bits.push(`for ${duration(entry.age_secs)}`);
  return el("div", { class: "r pr" },
    el("div", { style: "overflow-wrap:anywhere" }, el("strong", { class: "m" }, cut(entry.command || `process ${entry.pid}`, 200)),
      el("small", {}, cut(bits.join(", "), 120))),
    el("span", { class: "dim hp" }, `no. ${entry.pid}`),
    el("span", { class: "dim hp" }, ""),
    el("span", { class: "end" }));
}

function duration(seconds) {
  const whole = Math.max(0, Math.floor(Number(seconds) || 0));
  if (whole >= 86400) return counted(Math.floor(whole / 86400), "day", "days");
  if (whole >= 3600) return counted(Math.floor(whole / 3600), "hour", "hours");
  if (whole >= 60) return counted(Math.floor(whole / 60), "minute", "minutes");
  return counted(whole, "second", "seconds");
}

export const page = {
  path: "/processes",

  async read(params) {
    const options = { auto: params && params.auto };
    const answer = await ask("container.processes", {}, options);
    const about = await quiet(ask("container.about", {}, options));
    const listening = about && about.network && Array.isArray(about.network.listening) ? about.network.listening : [];
    const ports = [...new Set(listening.map((one) => Number(String(one).split(":").pop())).filter((port) => Number.isInteger(port) && port > 0))];
    return { ...answer, ports };
  },

  draw(data) {
    const all = Array.isArray(data.processes) ? data.processes : [];
    const started = Array.isArray(data.runs) ? data.runs : [];
    const count = Number(data.count) || all.length;
    const root = stack(notice());
    root.append(el("div", { class: "hd" }, el("div", {}, el("h1", {}, "Processes"),
      el("p", {}, count ? `${counted(count, "process", "processes")} in this container${count > all.length ? `; the newest ${all.length} are listed` : ""}.` : "Nothing is listed."))));

    root.append(el("h2", {}, "Started here"));
    const mine = el("section", { class: "panel rows" });
    if (started.length) for (const entry of started) mine.append(runLine(entry));
    else mine.append(el("p", { class: "dim" }, "Nothing that the agent or a page started is running."));
    root.append(mine);

    root.append(el("h2", {}, "Everything else"));
    const others = el("section", { class: "panel rows" });
    if (all.length) for (const entry of all) others.append(processLine(entry));
    else others.append(el("p", { class: "dim" }, "Nothing else is running."));
    root.append(others);

    const ports = data.ports || [];
    if (ports.length) {
      const first = ports[0];
      root.append(el("p", { class: "dim" },
        `${ports.length > 1 ? `Ports ${ports.join(", ")} are` : `Port ${first} is`} open inside the container only. To reach ${ports.length > 1 ? "them" : "it"} from your computer, the container must be started with `,
        el("span", { class: "m" }, `-p ${first}:${first}`), "."));
    }
    return root;
  },

  leave() {},
  forget() {},
};
