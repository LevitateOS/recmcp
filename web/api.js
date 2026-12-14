// What a page asks, by calling tools through the host. Every failure is a
// Refusal. The exports and their shapes are the ones of recweb's api.js; what
// they do is not built yet (brief 7).

export class Refusal extends Error {
  constructor(kind, text, command, code) {
    super(text || kind || "That did not work");
    this.name = "Refusal";
    this.kind = kind;
    this.text = text;
    this.command = command;
    this.code = code;
  }
}

const notBuilt = (what) => new Refusal("failed", `${what} from this page is not built yet.`);

// The answer of a reading operation.
export async function ask(op) {
  throw notBuilt(`Asking ${op}`);
}

// A change: `{run}` for a run, or its answer.
export async function change(op) {
  throw notBuilt(`Nothing was changed: ${op}`);
}

// The lines of a run from number `from` on, each given to `onLine`, until it
// ends; the answer is its end.
export async function follow() {
  throw notBuilt("Following a run");
}

export async function stop() {
  throw notBuilt("Stopping a run");
}

// The runs, newest first.
export async function runs() {
  throw notBuilt("Reading the runs");
}

// Which shell this is: `{shell, places, container, …}`.
export async function hello() {
  throw notBuilt("Reading which container this is");
}
