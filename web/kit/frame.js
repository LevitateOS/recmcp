// The frame, as the pages know it: the same names as recweb's, without
// addresses, because a view has none. Not built yet (brief 7).

import { Refusal } from "../api.js";

const notBuilt = (name) => () => {
  throw new Refusal("failed", `The frame's ${name} is not built yet.`);
};

// Open a page, as "/program/ripgrep".
export const go = notBuilt("go");
// Read the open page again.
export const readAgain = notBuilt("readAgain");
// What the bar marks as open.
export const setRail = notBuilt("setRail");
// The number beside a page in the bar.
export const setBadge = notBuilt("setBadge");
// What is read and when; a line that goes away again.
export const setStatus = notBuilt("setStatus");
export const flash = notBuilt("flash");
// There is no administrator here.
export const adminIsOn = () => false;
