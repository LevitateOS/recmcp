// The page of every run (#/run/ID,ID), drawn from its events, unless the
// program draws runs of that kind itself.

import { runs } from "../api.js";
import { backOf, drawerOf, leave, runView } from "../kit/run.js";
import { setRail } from "../kit/frame.js";

export const page = {
  path: "/run",

  async read(params) {
    if (!params.runs.length) throw new Error("No run was named.");
    return { ids: params.runs, seen: await runs() };
  },

  draw({ ids, seen }) {
    const first = seen.find((run) => run.id === ids[0]);
    setRail(backOf(first && first.op));
    const draw = first && drawerOf(first.op);
    if (draw) return draw(first.id, first);
    return runView(ids, { records: seen });
  },

  // Going away ends every follow at once, so that a run that finishes now
  // does not write its words on the next page.
  leave,
};
