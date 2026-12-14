// The bar of pages, and which page is open. Not built yet (brief 7).
//
// A page is a module under pages/ with `title`, `load()` and `draw(root, data)`,
// as in recweb.

import { Refusal } from "./api.js";

export function start() {
  throw new Refusal("failed", "The pages in a chat are not built yet.");
}
