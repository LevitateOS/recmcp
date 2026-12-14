// The conversation with the host: ui/initialize, results, theme, size, message,
// open-link. Not built yet (brief 7).

import { Refusal } from "./api.js";

// Call a tool through the host, and give its structured answer.
export async function callTool(name) {
  throw new Refusal("failed", `Nothing was asked: calling ${name} is not built yet.`);
}
