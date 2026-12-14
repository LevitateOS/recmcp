//! The tools: what the agent and the pages may call, and what each answers.
//!
//! Every answer says the whole of it in words first (`content`), for an agent
//! without pages, and then the same facts as JSON. What a stranger wrote (a
//! recipe, a file, a command's output) stands between marked lines in the
//! words ([`clean::quoted`]) and is cleaned in the JSON. No answer is longer
//! than 12 KB.
//!
//! A tool that changes something builds its question from checked facts only
//! ([`Facts`], read from `recipe info --json`) and hands it to [`ask::need`];
//! nothing else makes an [`ask::Allowed`]. A tool is called again with the same
//! arguments when the host answers a question (2026-07-28), so a question and
//! its binding are made from the same state in the same words, with nothing
//! random and no time in them.

use crate::ask::{self, Binding, ConfirmedBy, Done, Question, Stop};
use crate::clean;
use crate::mcp::{self, Host, Options};
use crate::ops::{self, container, Context, Op};
use crate::run;
use crate::wire::{By, Failure, FailureKind, ListedRun, OutputLine};
use crate::Surface;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::Duration;

/// Whose tool it is. Known from the tool's name, and from nothing the caller
/// says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Agent,
    Page,
}

impl Side {
    /// As `run.json` keeps it.
    pub fn by(self) -> By {
        match self {
            Side::Agent => By::Agent,
            Side::Page => By::Page,
        }
    }
}

/// One tool, as `tools/list` says it.
#[derive(Clone, Copy)]
pub struct Tool {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// Whose tool it is when it is called.
    pub side: Side,
    /// `_meta.ui.visibility`: who may see it. `run_status` is both's.
    pub visible_to: &'static [Side],
    /// It opens the pages (`_meta.ui.resourceUri`).
    pub shows: bool,
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
    pub open_world: bool,
    pub input: fn() -> Value,
    pub output: fn() -> Value,
    pub run: fn(&Value, &Caller) -> Result<Reply, Stop>,
}

/// Who calls a tool, and what there is to answer with.
pub struct Caller<'a> {
    pub side: Side,
    pub surface: &'a Surface,
    pub options: &'a Options,
    /// The host and its connection: what it can ask, and whether it took this
    /// call back.
    pub host: &'a Host,
}

/// A tool's answer: the same facts twice, in words and as JSON.
#[derive(Debug, Clone)]
pub struct Reply {
    /// The one text block, at most 12 KB.
    pub text: String,
    pub structured: Value,
}

type Out = Result<Reply, Stop>;

/// The longest answer in words.
const TEXT_MAX: usize = 12_000;
/// What a run's lines may take of an answer.
const LINES_MAX: usize = 6_000;
/// How long a question may be, with a margin under the 2 KB `ask.rs` allows.
const QUESTION_MAX: usize = 1_900;
/// How many recipes `find_recipes` gives at a time.
const PAGE: usize = 20;

// ------------------------------------------------------------------- the list

/// Every tool, in the order the host is told.
pub static TOOLS: &[Tool] = &[
    Tool {
        name: "show",
        title: "Show a page",
        description: "Opens a page for the person, beside the chat or in it: overview, browse, program (needs `name`), installed, run (needs `run`), storage, sources, files (`path` optional), processes or image. The answer also says in words what the page shows, so you do not need the page.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: true,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                json!({
                    "page": {"type": "string", "enum": ["overview", "browse", "program", "installed", "run", "storage", "sources", "files", "processes", "image"], "description": "Which page."},
                    "name": text_schema("The program, for the page `program`."),
                    "run": text_schema("The run, for the page `run`."),
                    "path": text_schema("The folder or file, for the page `files`.")
                }),
                &["page"],
            )
        },
        output: || out(json!({"page": {"type": "string"}, "container": {"type": "string"}, "summary": {"type": "string"}}), &["page", "container", "summary"]),
        run: show,
    },
    Tool {
        name: "container",
        title: "About this container",
        description: "Facts about the container: `about` (what it is, the account, folders, listening ports, runs under way), `storage` (what takes space and what can go), `sources` (where recipes come from) or `processes` (what runs now).",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                json!({"what": {"type": "string", "enum": ["about", "storage", "sources", "processes"], "description": "Which facts."}}),
                &["what"],
            )
        },
        output: || out(json!({"what": {"type": "string"}}), &["what"]),
        run: container_tool,
    },
    Tool {
        name: "find_recipes",
        title: "Find programs",
        description: "Searches the recipes that can run in this container, 20 at a time, by words and category. Without words it lists them all in order. `all` also lists those that cannot run here, with the reason. Continue with `after` set to the last name you got.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                json!({
                    "words": text_schema("Words to look for in the name, the description and the commands. Every word must be there."),
                    "category": text_schema("Only this category."),
                    "all": {"type": "boolean", "description": "Also the recipes that cannot run here, with Recipe's reason."},
                    "after": text_schema("Continue after this recipe name.")
                }),
                &[],
            )
        },
        output: || out(json!({
            "found": {"type": "integer"},
            "recipes": {"type": "array", "items": {"type": "object", "properties": {
                "name": {"type": "string"}, "version": {"type": "string"}, "description": {"type": "string"},
                "category": {"type": "string"}, "installed": {"type": "boolean"}, "why_not": {"type": "string"}, "source": {"type": "string"}}}},
            "more": {"type": "object"}
        }), &["found", "recipes"]),
        run: find_recipes,
    },
    Tool {
        name: "read_recipe",
        title: "Read about a program",
        description: "One recipe: what it does, the commands it adds, what its installation may use (hosts, download size, memory, time), what it keeps, and what is new compared with the installed version. `text` adds the recipe's own text.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                json!({
                    "name": text_schema("The recipe's name."),
                    "source": text_schema("The source it comes from, when two sources have the name."),
                    "text": {"type": "boolean", "description": "Also give the recipe's text."}
                }),
                &["name"],
            )
        },
        output: || out(json!({
            "name": {"type": "string"}, "version": {"type": "string"}, "source": {"type": "string"}, "sha256": {"type": "string"},
            "does": {"type": "string"}, "programs": {"type": "array", "items": {"type": "string"}}, "keeps": {"type": "array", "items": {"type": "string"}},
            "homepage": {"type": "string"}, "license": {"type": "string"}, "why_not": {"type": "string"},
            "uses": {"type": "object"}, "new_since_installed": {"type": "array"}, "recipe_text": {"type": "string"}
        }), &["name", "version", "uses"]),
        run: read_recipe,
    },
    Tool {
        name: "installed",
        title: "What is installed",
        description: "The installed programs with their versions, which have an update, and what each update newly asks for. `upstream` also asks the programs' upstreams for newer versions, which takes longer and reaches the network.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: true,
        input: || obj(json!({"upstream": {"type": "boolean", "description": "Also ask upstream for newer versions."}}), &[]),
        output: || out(json!({"programs": {"type": "array", "items": {"type": "object"}}}), &["programs"]),
        run: installed,
    },
    Tool {
        name: "run_status",
        title: "Follow a run",
        description: "Follows work that goes on by itself: an install, an update, a command. Without `run` it lists the newest runs. With `run` it gives the state, the step, the output and, at the end, the result; `after` continues from the `next` you got, and `wait_secs` (0 to 45) waits for news.",
        side: Side::Agent,
        visible_to: &[Side::Agent, Side::Page],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                json!({
                    "run": text_schema("The run's number."),
                    "after": {"type": "integer", "minimum": 0, "description": "The number of the last line you saw (the `next` of the last answer); you get the lines after it."},
                    "wait_secs": {"type": "integer", "minimum": 0, "maximum": 45, "description": "Wait up to this long for news."}
                }),
                &[],
            )
        },
        output: || out(json!({
            "run": {"type": "string"}, "title": {"type": "string"}, "command": {"type": "string"}, "state": {"type": "string"},
            "step": {"type": "string"}, "progress": {"type": "object"}, "lines": {"type": "array"}, "next": {"type": "integer"},
            "result": {"type": "object"}, "runs": {"type": "array"}
        }), &[]),
        run: run_status,
    },
    Tool {
        name: "read_file",
        title: "Read a file or folder",
        description: "A text file (from a line on, at most 10 KB at a time) or the names in a folder. A link is not followed: the answer says where it leads. Devices, pipes and sockets are not opened.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                json!({
                    "path": text_schema("The file or folder. Without a leading `/` it is relative to /work, or the home when there is no /work."),
                    "from_line": {"type": "integer", "minimum": 1, "description": "The first line to give."},
                    "lines": {"type": "integer", "minimum": 1, "maximum": 2000, "description": "At most this many lines."}
                }),
                &["path"],
            )
        },
        output: || out(json!({"kind": {"type": "string"}, "path": {"type": "string"}}), &["kind", "path"]),
        run: read_file,
    },
    Tool {
        name: "containerfile",
        title: "Containerfile for this container",
        description: "The text of a Containerfile that installs the same programs in a new image, and the command to build it. It does not build anything. `names` limits it to some programs; `from` names the image to start from.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                json!({
                    "names": names_schema("Only these programs.", 200),
                    "from": text_schema("The image to start from, such as ghcr.io/levitateos/acornoci@sha256:…")
                }),
                &[],
            )
        },
        output: || out(json!({"text": {"type": "string"}, "build_command": {"type": "string"}, "unproven": {"type": "array", "items": {"type": "string"}}}), &["text", "build_command", "unproven"]),
        run: containerfile,
    },
    Tool {
        name: "install",
        title: "Install programs",
        description: "Installs one to ten programs, with what they need. The person is asked first, once, with all the programs. It returns a run at once: follow it with `run_status`.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: true,
        read_only: false,
        destructive: false,
        idempotent: true,
        open_world: true,
        input: || obj(json!({"names": names_schema("The recipes to install.", 10)}), &["names"]),
        output: || out(json!({
            "runs": {"type": "array", "items": {"type": "string"}},
            "programs": {"type": "array", "items": {"type": "object"}},
            "confirmed_by": {"type": "string"}
        }), &["runs", "programs", "confirmed_by"]),
        run: install,
    },
    Tool {
        name: "update",
        title: "Update programs",
        description: "Updates the named programs, or, without names, every program whose update asks for nothing new. Updates that ask for more are left out and named, so that you can ask for them by name. The person is asked first.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: true,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: true,
        input: || obj(json!({"names": names_schema("The programs to update.", 10)}), &[]),
        output: || out(json!({
            "runs": {"type": "array", "items": {"type": "string"}},
            "programs": {"type": "array", "items": {"type": "object"}},
            "confirmed_by": {"type": "string"},
            "left_out": {"type": "array", "items": {"type": "object"}}
        }), &["runs", "programs", "confirmed_by"]),
        run: update,
    },
    Tool {
        name: "remove",
        title: "Remove programs",
        description: "Removes installed programs. The person is asked first. `keep_files` keeps the downloads and build material of the programs too.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: true,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                json!({
                    "names": names_schema("The programs to remove.", 10),
                    "keep_files": {"type": "boolean", "description": "Keep their downloads and build material."}
                }),
                &["names"],
            )
        },
        output: || out(json!({
            "runs": {"type": "array", "items": {"type": "string"}},
            "programs": {"type": "array", "items": {"type": "object"}},
            "confirmed_by": {"type": "string"}
        }), &["runs", "programs", "confirmed_by"]),
        run: remove,
    },
    Tool {
        name: "change_sources",
        title: "Change where recipes come from",
        description: "`add` a source (an `address` or a `folder`), `remove` one (`name`), or `refresh` the lists (all, or one `name`). Adding and removing ask the person. Recipes from a folder you wrote are installed like any other, and the question says they are from that folder.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: true,
        input: || {
            obj(
                json!({
                    "action": {"type": "string", "enum": ["add", "remove", "refresh"]},
                    "address": text_schema("For `add`: a repository on github.com or gitlab.com, or the address its files are fetched from."),
                    "folder": text_schema("For `add`: a folder of recipes on this computer, as an absolute path."),
                    "name": text_schema("For `remove`: the source. For `refresh`: only this source.")
                }),
                &["action"],
            )
        },
        output: || out(json!({"run": {"type": "string"}}), &["run"]),
        run: change_sources,
    },
    Tool {
        name: "clean_up",
        title: "Clean up",
        description: "Deletes downloads, build leftovers or old logs. Recipe fetches or makes the first two again when they are needed. `name` limits it to one program.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                json!({
                    "what": {"type": "string", "enum": ["downloads", "build", "logs"]},
                    "name": text_schema("Only this program.")
                }),
                &["what"],
            )
        },
        output: || out(json!({"run": {"type": "string"}}), &["run"]),
        run: clean_up,
    },
    Tool {
        name: "run_command",
        title: "Run a command",
        description: "Runs a command line (`sh -c`) as the container's ordinary account, in `folder` (/work if it exists, else the home). The person is asked for every command, or once for all commands for one hour: then you get a `pass`, which you send with your next commands and files. Waits up to `wait_secs` (default 20) and then goes on as a run.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: false,
        open_world: true,
        input: || {
            obj(
                json!({
                    "command": {"type": "string", "maxLength": 1400, "description": "The command line. Longer ones: write a file and run that."},
                    "folder": text_schema("Where it starts, an absolute path."),
                    "input": {"type": "string", "description": "Text for its standard input."},
                    "wait_secs": {"type": "integer", "minimum": 0, "maximum": 45, "description": "How long to wait for it to end; 20 if left out."},
                    "pass": text_schema("The pass from an earlier answer.")
                }),
                &["command"],
            )
        },
        output: || out(json!({
            "run": {"type": "string"}, "state": {"type": "string"}, "exit_code": {"type": "integer"},
            "lines": {"type": "array"}, "next": {"type": "integer"}, "pass": {"type": "string"}
        }), &["run", "state"]),
        run: run_command,
    },
    Tool {
        name: "write_file",
        title: "Write a text file",
        description: "Writes a text file (up to 256 KB). A file that is there is only replaced when you send `expect_sha256`, the sha256 that `read_file` gave. It is written beside and renamed over, never through a link. The person is asked, like for a command, and a `pass` counts.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                json!({
                    "path": text_schema("The file."),
                    "text": {"type": "string", "maxLength": 262144, "description": "What to write."},
                    "expect_sha256": text_schema("The sha256 of the file you are replacing."),
                    "pass": text_schema("The pass from an earlier answer.")
                }),
                &["path", "text"],
            )
        },
        output: || out(json!({"path": {"type": "string"}, "bytes": {"type": "integer"}, "sha256": {"type": "string"}, "pass": {"type": "string"}}), &["path", "bytes", "sha256"]),
        run: write_file,
    },
    Tool {
        name: "stop_run",
        title: "Stop a run",
        description: "Stops a run. Always allowed.",
        side: Side::Agent,
        visible_to: &[Side::Agent, Side::Page],
        shows: false,
        read_only: false,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({"run": text_schema("The run's number.")}), &["run"]),
        output: || out(json!({"run": {"type": "string"}, "state": {"type": "string"}}), &["run", "state"]),
        run: stop_run,
    },
    Tool {
        name: "page_read",
        title: "Read for a page",
        description: "For the pages the person sees. It answers reads only, and refuses every operation that changes something.",
        side: Side::Page,
        visible_to: &[Side::Page],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({"op": text_schema("The operation."), "args": {"type": "object"}}), &["op"]),
        output: || json!({"type": "object"}),
        run: page_read,
    },
    Tool {
        name: "page_change",
        title: "Change for a page",
        description: "For the pages the person sees. A change is asked about like any other; where the host shows no question it is refused, and the page hands the sentence to the agent.",
        side: Side::Page,
        visible_to: &[Side::Page],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: false,
        open_world: true,
        input: || obj(json!({"op": text_schema("The operation."), "args": {"type": "object"}}), &["op"]),
        output: || json!({"type": "object"}),
        run: page_change,
    },
];

/// Call a tool by its name.
pub fn call(
    name: &str,
    args: &Value,
    surface: &Surface,
    options: &Options,
    host: &Host,
) -> Result<Reply, Stop> {
    let tool = TOOLS.iter().find(|tool| tool.name == name).ok_or_else(|| {
        Failure::new(
            FailureKind::BadRequest,
            format!("There is no tool called `{name}`."),
        )
    })?;
    let caller = Caller {
        side: tool.side,
        surface,
        options,
        host,
    };
    (tool.run)(args, &caller)
}

// -------------------------------------------------------------------- schemas

fn obj(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

fn out(properties: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required})
}

fn text_schema(description: &str) -> Value {
    json!({"type": "string", "description": description})
}

fn names_schema(description: &str, most: usize) -> Value {
    json!({
        "type": "array",
        "minItems": 1,
        "maxItems": most,
        "items": {"type": "string", "pattern": "^([a-z0-9._-]{1,128}:)?[a-z0-9._-]{1,128}$"},
        "description": format!("{description} Recipe names, as `ripgrep` or `SOURCE:ripgrep`."),
    })
}

// -------------------------------------------------------------------- helpers

fn bad(text: impl Into<String>) -> Stop {
    Stop::Failed(Failure::new(FailureKind::BadRequest, text))
}

fn refused(text: impl Into<String>) -> Stop {
    Stop::Failed(Failure::new(FailureKind::Refused, text))
}

fn failed(text: impl Into<String>) -> Stop {
    Stop::Failed(Failure::new(FailureKind::Failed, text))
}

/// The arguments of a call, with no name that the tool does not take.
struct Args<'a>(&'a Map<String, Value>);

fn args<'a>(value: &'a Value, tool: &str, allowed: &[&str]) -> Result<Args<'a>, Stop> {
    static EMPTY: std::sync::OnceLock<Map<String, Value>> = std::sync::OnceLock::new();
    let map = match value {
        Value::Object(map) => map,
        Value::Null => EMPTY.get_or_init(Map::new),
        _ => return Err(bad("The arguments must be one JSON object.")),
    };
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(bad(format!(
                "`{tool}` takes no argument `{}`. It takes: {}.",
                clean::clean(key, 40),
                if allowed.is_empty() { "none".to_string() } else { allowed.join(", ") }
            )));
        }
    }
    Ok(Args(map))
}

impl Args<'_> {
    fn text(&self, key: &str) -> Result<Option<&str>, Stop> {
        match self.0.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(text)) => Ok(Some(text)),
            Some(_) => Err(bad(format!("`{key}` must be text."))),
        }
    }

    fn need(&self, key: &str) -> Result<&str, Stop> {
        self.text(key)?
            .ok_or_else(|| bad(format!("`{key}` is needed.")))
    }

    fn flag(&self, key: &str) -> Result<bool, Stop> {
        match self.0.get(key) {
            None | Some(Value::Null) => Ok(false),
            Some(Value::Bool(flag)) => Ok(*flag),
            Some(_) => Err(bad(format!("`{key}` must be true or false."))),
        }
    }

    fn number(&self, key: &str, least: u64, most: u64) -> Result<Option<u64>, Stop> {
        match self.0.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => match value.as_u64() {
                Some(number) if (least..=most).contains(&number) => Ok(Some(number)),
                _ => Err(bad(format!("`{key}` must be a whole number from {least} to {most}."))),
            },
        }
    }

    /// A list of recipe names, each checked, without repeats.
    fn names(&self, key: &str, most: usize) -> Result<Vec<String>, Stop> {
        let Some(value) = self.0.get(key).filter(|value| !value.is_null()) else {
            return Ok(Vec::new());
        };
        let list = value
            .as_array()
            .ok_or_else(|| bad(format!("`{key}` must be a list of names.")))?;
        if list.len() > most {
            return Err(bad(format!("`{key}` takes at most {most} names; {} came.", list.len())));
        }
        let mut names: Vec<String> = Vec::new();
        for item in list {
            let text = item.as_str().ok_or_else(|| bad(format!("`{key}` must be a list of names.")))?;
            let name = ops::qualified_name(text).ok_or_else(|| {
                bad(format!(
                    "`{}` is not a recipe name: lowercase letters, digits, `.`, `_` and `-`, optionally after `SOURCE:`.",
                    clean::clean(text, 80)
                ))
            })?;
            if !names.contains(&name) {
                names.push(name);
            }
        }
        Ok(names)
    }
}

fn context(caller: &Caller) -> Context {
    Context::new(caller.surface, caller.options.dev, caller.side.by())
}

fn op_named(caller: &Caller, name: &str) -> Result<&'static Op, Stop> {
    caller
        .surface
        .find(name)
        .ok_or_else(|| failed(format!("This program has no operation `{name}`. This is a fault in it.")))
}

/// Run a read of the table.
fn read(caller: &Caller, name: &str, arguments: Value) -> Result<Value, Stop> {
    let op = op_named(caller, name)?;
    Ok(ops::read(op, &arguments, &context(caller))?)
}

fn text_of(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn texts_of(value: &Value, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(Value::as_str).map(str::to_string).collect())
        .unwrap_or_default()
}

/// A short stranger's word for a sentence: cleaned and one line.
fn word(text: &str, most: usize) -> String {
    clean::clean(text, most).replace('\n', " ")
}

fn bytes_words(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let number = bytes as f64;
    let trim = |value: f64, unit: &str| {
        let text = format!("{value:.1}");
        format!("{} {unit}", text.strip_suffix(".0").unwrap_or(&text))
    };
    if number >= KIB * KIB * KIB {
        trim(number / (KIB * KIB * KIB), "GiB")
    } else if number >= KIB * KIB {
        trim(number / (KIB * KIB), "MiB")
    } else if number >= KIB {
        trim(number / KIB, "KiB")
    } else {
        format!("{bytes} bytes")
    }
}

fn seconds_words(seconds: u64) -> String {
    if seconds >= 3600 && seconds % 3600 == 0 {
        let hours = seconds / 3600;
        format!("{hours} hour{}", if hours == 1 { "" } else { "s" })
    } else if seconds >= 60 {
        let minutes = seconds.div_ceil(60);
        format!("{minutes} minute{}", if minutes == 1 { "" } else { "s" })
    } else {
        format!("{seconds} seconds")
    }
}

/// An answer in words, built up line by line within the 12 KB.
struct Doc {
    text: String,
}

impl Doc {
    fn new() -> Doc {
        Doc { text: String::new() }
    }

    fn line(&mut self, text: impl AsRef<str>) -> &mut Doc {
        self.text.push_str(text.as_ref());
        self.text.push('\n');
        self
    }

    /// A stranger's text between marked lines, as long as there is room for.
    fn quoted(&mut self, origin: &str, body: &str, most: usize) -> &mut Doc {
        let room = TEXT_MAX.saturating_sub(self.text.len() + 400);
        if room < 200 {
            self.line(format!("[Text from {} left out: this answer is full.]", word(origin, 60)));
            return self;
        }
        let block = clean::quoted(origin, body, most.min(room));
        self.line(block)
    }

    fn finish(self) -> String {
        let mut text = self.text.trim_end().to_string();
        if text.len() > TEXT_MAX {
            let mut end = TEXT_MAX - 80;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str("\n[This answer was cut at 12 KB.]");
        }
        text
    }
}

fn reply(doc: Doc, structured: Value) -> Out {
    Ok(Reply {
        text: doc.finish(),
        structured,
    })
}

// ------------------------------------------------------------------ the world

/// What Recipe knows of one recipe, from `recipe info --json` and the list.
#[derive(Debug, Clone)]
struct Facts {
    name: String,
    version: String,
    source: String,
    /// `folder`, `remote` or ``.
    source_kind: String,
    source_path: String,
    approval: String,
    sha256: String,
    /// `deps` and `build_deps`, as names.
    needs: Vec<String>,
    hosts: Vec<String>,
    download_max: Option<u64>,
    memory_mib: Option<u64>,
    timeout_secs: Option<u64>,
    in_ginux: bool,
    runs_here: bool,
    /// Why not, in Recipe's words, when it cannot run here or for this account.
    why_not: Option<String>,
    programs: Vec<String>,
    keeps: Vec<String>,
    details: String,
    homepage: String,
    license: String,
    category: String,
    description: String,
    installed_version: Option<String>,
}

/// The catalog as Recipe lists it, and what is installed.
struct World {
    entries: Vec<Value>,
    sources: Vec<Value>,
}

fn world(caller: &Caller) -> Result<World, Stop> {
    let list = read(caller, "recipe.list", json!({}))?;
    Ok(World {
        entries: list["recipes"].as_array().cloned().unwrap_or_default(),
        sources: list["sources"].as_array().cloned().unwrap_or_default(),
    })
}

impl World {
    /// The entry a name stands for. `SOURCE:NAME` is exact; a plain name must
    /// be in one source, or in the `prefer`red one.
    fn pick(&self, wanted: &str, prefer: Option<&str>) -> Result<&Value, Stop> {
        let (source, name) = match wanted.split_once(':') {
            Some((source, name)) => (Some(source), name),
            None => (None, wanted),
        };
        let found: Vec<&Value> = self
            .entries
            .iter()
            .filter(|entry| entry["name"].as_str() == Some(name))
            .filter(|entry| source.is_none_or(|source| entry["source"].as_str() == Some(source)))
            .collect();
        match found.as_slice() {
            [] => Err(refused(format!(
                "There is no recipe called `{}`. `find_recipes` searches by words.",
                word(wanted, 80)
            ))),
            [one] => Ok(one),
            several => {
                if let Some(chosen) = prefer.and_then(|prefer| {
                    several.iter().find(|entry| entry["source"].as_str() == Some(prefer))
                }) {
                    return Ok(chosen);
                }
                let sources: Vec<String> = several.iter().map(|entry| word(&text_of(entry, "source"), 40)).collect();
                Err(refused(format!(
                    "`{}` is in several sources ({}). Name it with its source, as `{}:{}`.",
                    word(name, 80),
                    sources.join(", "),
                    sources.first().cloned().unwrap_or_default(),
                    word(name, 80)
                )))
            }
        }
    }

    fn source_kind(&self, name: &str) -> (String, String) {
        self.sources
            .iter()
            .find(|source| source["name"].as_str() == Some(name))
            .map(|source| (text_of(source, "kind"), text_of(source, "path")))
            .unwrap_or_default()
    }

    fn installed(&self) -> BTreeMap<String, String> {
        self.entries
            .iter()
            .filter(|entry| entry["state"].as_str() == Some("installed"))
            .map(|entry| {
                (
                    text_of(entry, "name"),
                    entry["installed_version"].as_str().unwrap_or_default().to_string(),
                )
            })
            .collect()
    }
}

/// Everything Recipe says about one recipe, which an approval is made from.
fn facts_of(caller: &Caller, world: &World, entry: &Value) -> Result<Facts, Stop> {
    let name = text_of(entry, "name");
    let source = text_of(entry, "source");
    let qualified = if source.is_empty() { name.clone() } else { format!("{source}:{name}") };
    let info = match read(caller, "recipe.info", json!({"name": qualified})) {
        Ok(info) => info,
        Err(Stop::Failed(_)) if qualified != name => read(caller, "recipe.info", json!({"name": name}))?,
        Err(other) => return Err(other),
    };
    let about = &info["about"];
    let needs = &info["needs"];
    let (source_kind, source_path) = world.source_kind(&source);
    let mut deps = texts_of(&info, "deps");
    deps.extend(texts_of(&info, "build_deps"));
    let why_not = info["account_reason"]
        .as_str()
        .or_else(|| info["not_runnable_reason"].as_str())
        .filter(|_| info["account_reason"].is_string() || info["runs_here"].as_bool() == Some(false))
        .map(|reason| reason.lines().next().unwrap_or(reason).to_string());
    Ok(Facts {
        name: text_of(&info, "name"),
        version: text_of(&info, "version"),
        source,
        source_kind,
        source_path,
        approval: text_of(&info, "approval"),
        sha256: text_of(&info, "sha256"),
        needs: deps,
        hosts: texts_of(needs, "network"),
        download_max: needs["network_max_bytes"].as_u64(),
        memory_mib: needs["memory_mib"].as_u64(),
        timeout_secs: needs["timeout_secs"].as_u64(),
        in_ginux: info["runs_in"].as_str() == Some("ginux"),
        runs_here: info["runs_here"].as_bool().unwrap_or(false),
        why_not,
        programs: texts_of(&about["adds"], "programs"),
        keeps: texts_of(about, "keeps"),
        details: text_of(about, "details"),
        homepage: text_of(about, "homepage"),
        license: text_of(about, "license"),
        category: text_of(about, "category"),
        description: text_of(&info, "description"),
        installed_version: entry["installed_version"].as_str().map(str::to_string),
    })
}

/// The named recipes and everything they need, each read once: the named ones
/// first in the order given, then what they need. The approvals cover all of
/// them, because Recipe asks for every recipe that would run.
fn gather(caller: &Caller, world: &World, wanted: &[String]) -> Result<Vec<Facts>, Stop> {
    let mut found: Vec<Facts> = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut queue: VecDeque<(String, Option<String>)> = wanted.iter().map(|name| (name.clone(), None)).collect();
    while let Some((wanted, prefer)) = queue.pop_front() {
        let entry = world.pick(&wanted, prefer.as_deref())?;
        let key = (text_of(entry, "source"), text_of(entry, "name"));
        if !seen.insert(key) {
            continue;
        }
        if found.len() >= 40 {
            return Err(refused("These programs need more than 40 recipes together. Ask for fewer."));
        }
        let facts = facts_of(caller, world, entry)?;
        for need in &facts.needs {
            queue.push_back((need.clone(), Some(facts.source.clone())));
        }
        found.push(facts);
    }
    Ok(found)
}

/// Refuse what cannot run here, with Recipe's own reason.
fn runnable(facts: &[Facts], named: usize) -> Result<(), Stop> {
    for (index, each) in facts.iter().enumerate() {
        let installed = each.installed_version.is_some();
        if (index < named || !installed) && (!each.runs_here || each.why_not.is_some()) {
            let why = each
                .why_not
                .clone()
                .unwrap_or_else(|| "Recipe says it cannot run here.".to_string());
            let who = if index < named {
                format!("`{}`", word(&each.name, 80))
            } else {
                format!("`{}`, which the programs you asked for need,", word(&each.name, 80))
            };
            return Err(refused(format!(
                "Nothing was changed. {who} cannot run in this container. Recipe says: {}. `find_recipes` lists what can.",
                word(&why, 300).trim_end_matches('.')
            )));
        }
    }
    Ok(())
}

fn source_words(each: &Facts) -> String {
    if each.source == "levitate" {
        "LevitateOS's source".to_string()
    } else if each.source_kind == "folder" {
        format!(
            "the folder {} (not from LevitateOS)",
            word(&each.source_path, 120)
        )
    } else if each.source.is_empty() {
        "a recipe file on this computer (not from LevitateOS)".to_string()
    } else {
        format!("the source {} (not LevitateOS's)", word(&each.source, 60))
    }
}

/// `host:443` is `host`; another port stays.
fn host_words(host: &str) -> String {
    word(host.strip_suffix(":443").unwrap_or(host), 80)
}

fn change_words(change: &Value) -> String {
    let field = word(&text_of(change, "field"), 40);
    let before = word(&text_of(change, "before"), 80);
    let after = word(&text_of(change, "after"), 80);
    match change["kind"].as_str() {
        Some("added") => format!("{field}: now also {}", host_words(&after)),
        Some("removed") => format!("{field}: no longer {}", host_words(&before)),
        _ => format!("{field}: {before} became {after}"),
    }
}

// --------------------------------------------------------------- what changes

/// What a change comes to, before anybody is asked.
struct Plan {
    op: &'static Op,
    args: Value,
    question: Option<Question>,
    approvals: Vec<(String, String)>,
    /// The programs it is about, with the versions they get.
    programs: Vec<(String, String)>,
    /// Something to say instead: there is nothing to do.
    nothing: Option<String>,
    left_out: Vec<Value>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Verb {
    Install,
    Update,
    Download,
    Build,
}

impl Verb {
    fn word(self) -> &'static str {
        match self {
            Verb::Install => "Install",
            Verb::Update => "Update",
            Verb::Download => "Download",
            Verb::Build => "Build",
        }
    }

    fn command(self) -> &'static str {
        match self {
            Verb::Install => "install",
            Verb::Update => "update",
            Verb::Download => "download",
            Verb::Build => "build",
        }
    }
}

fn fit(text: String) -> Result<String, Stop> {
    if text.len() > QUESTION_MAX {
        return Err(refused(
            "Nothing was changed. The question for this would be longer than the 2 KB a question may be. Ask for fewer programs at once.",
        ));
    }
    Ok(text)
}

fn question(text: String, yes: &str, no: &str) -> Result<Question, Stop> {
    Ok(Question {
        text: fit(text)?,
        yes: yes.to_string(),
        no: no.to_string(),
    })
}

/// The approvals of all the recipes that would run, one per name, sorted.
fn approvals_of(facts: &[Facts]) -> Vec<(String, String)> {
    let mut approvals: BTreeMap<String, String> = BTreeMap::new();
    for each in facts {
        approvals.insert(each.name.clone(), each.approval.clone());
    }
    approvals.into_iter().collect()
}

/// The question of an install, update, download or build, from the facts of
/// every recipe that would run. `changes` is what each update newly asks for.
fn fetch_question(
    verb: Verb,
    facts: &[Facts],
    named: usize,
    from: &BTreeMap<String, String>,
    changes: &BTreeMap<String, Vec<String>>,
    command: &str,
) -> Result<Question, Stop> {
    let mut text = format!("{} in the container {}:\n", verb.word(), mcp::system());
    for each in &facts[..named] {
        let version = word(&each.version, 40);
        let name = word(&each.name, 80);
        let line = match from.get(&each.name) {
            Some(old) if verb == Verb::Update => {
                format!("{name} {} to {version}, from {}", word(old, 40), source_words(each))
            }
            _ => format!("{name} {version}, from {}", source_words(each)),
        };
        text.push_str(&line);
        text.push('\n');
    }
    let along: Vec<&Facts> = facts[named..]
        .iter()
        .filter(|each| each.installed_version.is_none())
        .collect();
    if !along.is_empty() {
        let mut list: Vec<String> = along
            .iter()
            .take(8)
            .map(|each| format!("{} {}", word(&each.name, 60), word(&each.version, 30)))
            .collect();
        if along.len() > 8 {
            list.push(format!("and {} more", along.len() - 8));
        }
        text.push_str(&format!("Also installed, because they are needed: {}.\n", list.join(", ")));
    }
    // What runs: the named ones and what is installed along with them.
    let running: Vec<&Facts> = facts[..named].iter().chain(along.iter().copied()).collect();
    let mut hosts: BTreeSet<String> = BTreeSet::new();
    let mut total = 0u64;
    for each in &running {
        hosts.extend(each.hosts.iter().map(|host| host_words(host)));
        total = total.saturating_add(each.download_max.unwrap_or(0));
    }
    if hosts.is_empty() {
        text.push_str("Downloads nothing.\n");
    } else {
        let mut list: Vec<String> = hosts.iter().take(6).cloned().collect();
        if hosts.len() > 6 {
            list.push(format!("{} more hosts", hosts.len() - 6));
        }
        text.push_str(&format!(
            "Downloads at most {}, from {}.\n",
            bytes_words(total),
            join_and(&list)
        ));
    }
    let ginux: Vec<String> = running
        .iter()
        .filter(|each| each.in_ginux)
        .map(|each| word(&each.name, 60))
        .collect();
    if ginux.is_empty() {
        text.push_str("Starts no program while installing.\n");
    } else {
        text.push_str(&format!(
            "Starts programs while installing, in Ginux: {}.\n",
            ginux.join(", ")
        ));
    }
    for each in &facts[..named] {
        if let Some(list) = changes.get(&each.name).filter(|list| !list.is_empty()) {
            text.push_str(&format!(
                "New in {} compared with the installed one: {}.\n",
                word(&each.name, 60),
                list.iter().take(4).cloned().collect::<Vec<_>>().join("; ")
            ));
        }
    }
    if along.is_empty() {
        text.push_str("Nothing else comes with it.\n");
    }
    text.push_str(&format!("Command: {command}"));
    let yes = verb.word();
    question(text, yes, &format!("Do not {}", yes.to_lowercase()))
}

fn join_and(list: &[String]) -> String {
    match list {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// Install, download or build: from the named recipes.
fn plan_fetch(caller: &Caller, op: &'static Op, verb: Verb, args: Value, wanted: Vec<String>) -> Result<Plan, Stop> {
    let world = world(caller)?;
    let facts = gather(caller, &world, &wanted)?;
    let named = wanted.len().min(facts.len());
    runnable(&facts, named)?;
    // Updates the named ones would be: what they newly ask for.
    let updates = read(caller, "recipe.updates", json!({"place": "me"})).unwrap_or(Value::Null);
    let mut changes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut from: BTreeMap<String, String> = BTreeMap::new();
    for update in updates["updates"].as_array().into_iter().flatten() {
        let name = text_of(update, "name");
        if let Some(list) = update["changes"].as_array() {
            changes.insert(name.clone(), list.iter().map(change_words).collect());
        }
        from.insert(name, text_of(update, "from"));
    }
    if verb == Verb::Install
        && facts[..named]
            .iter()
            .all(|each| each.installed_version.as_deref() == Some(each.version.as_str()) && !from.contains_key(&each.name))
    {
        let list: Vec<String> = facts[..named]
            .iter()
            .map(|each| format!("{} {}", word(&each.name, 80), word(&each.version, 40)))
            .collect();
        return Ok(Plan {
            op,
            args,
            question: None,
            approvals: Vec::new(),
            programs: Vec::new(),
            nothing: Some(format!(
                "Already installed: {}. Nothing was changed, and nobody was asked.",
                list.join(", ")
            )),
            left_out: Vec::new(),
        });
    }
    let command = format!("recipe {} {}", verb.command(), wanted.join(" "));
    let question = fetch_question(verb, &facts, named, &from, &changes, &command)?;
    Ok(Plan {
        op,
        args,
        question: Some(question),
        approvals: approvals_of(&facts),
        programs: facts[..named].iter().map(|each| (each.name.clone(), each.version.clone())).collect(),
        nothing: None,
        left_out: Vec::new(),
    })
}

/// Update the named programs, or every one that asks for nothing new.
fn plan_update(caller: &Caller, op: &'static Op, named: Vec<String>, extra: Option<&Value>) -> Result<Plan, Stop> {
    let updates = read(caller, "recipe.updates", json!({"place": "me"}))?;
    let all = updates["updates"].as_array().cloned().unwrap_or_default();
    let mut left_out: Vec<Value> = Vec::new();
    let mut chosen: Vec<String> = Vec::new();
    if named.is_empty() {
        for update in &all {
            let name = text_of(update, "name");
            let known = update["changes_known"].as_bool() != Some(false);
            let changes: Vec<String> = update["changes"].as_array().map(|list| list.iter().map(change_words).collect()).unwrap_or_default();
            if known && changes.is_empty() {
                chosen.push(name);
            } else if !known {
                left_out.push(json!({"name": name, "why": "Recipe has no record of what the installed version asked for, so what is new is not known. Ask for it by name to include it."}));
            } else {
                left_out.push(json!({"name": name, "why": format!("Its newer recipe asks for more: {}. Ask for it by name to include it.", changes.iter().take(3).cloned().collect::<Vec<_>>().join("; "))}));
            }
        }
    } else {
        for name in &named {
            let plain = name.rsplit(':').next().unwrap_or(name);
            if all.iter().any(|update| update["name"].as_str() == Some(plain)) {
                chosen.push(plain.to_string());
            } else {
                left_out.push(json!({"name": plain, "why": "It has no update here: it is not installed, or its recipe is as new as the installed one."}));
            }
        }
    }
    chosen.sort();
    chosen.dedup();
    let mut args = json!({"place": "me", "names": chosen});
    if let Some(extra) = extra {
        if let Some(keep) = extra.get("keep") {
            args["keep"] = keep.clone();
        }
    }
    if chosen.is_empty() {
        let why = if left_out.is_empty() {
            "Nothing to update: every program is as new as its recipe.".to_string()
        } else {
            "Nothing to update that asks for nothing new.".to_string()
        };
        return Ok(Plan { op, args, question: None, approvals: Vec::new(), programs: Vec::new(), nothing: Some(why), left_out });
    }
    let world = world(caller)?;
    let facts = gather(caller, &world, &chosen)?;
    let named_count = chosen.len().min(facts.len());
    runnable(&facts, named_count)?;
    let mut changes: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut from: BTreeMap<String, String> = BTreeMap::new();
    for update in &all {
        let name = text_of(update, "name");
        changes.insert(name.clone(), update["changes"].as_array().map(|list| list.iter().map(change_words).collect()).unwrap_or_default());
        from.insert(name, text_of(update, "from"));
    }
    let command = format!("recipe update {}", chosen.join(" "));
    let question = fetch_question(Verb::Update, &facts, named_count, &from, &changes, &command)?;
    Ok(Plan {
        op,
        args,
        question: Some(question),
        approvals: approvals_of(&facts),
        programs: facts[..named_count].iter().map(|each| (each.name.clone(), each.version.clone())).collect(),
        nothing: None,
        left_out,
    })
}

fn plan_remove(caller: &Caller, op: &'static Op, args: Value, wanted: Vec<String>, only_program: bool) -> Result<Plan, Stop> {
    let world = world(caller)?;
    let installed = world.installed();
    let mut text = format!("Remove from the container {}:\n", mcp::system());
    let mut programs = Vec::new();
    let mut stays: Vec<String> = Vec::new();
    for name in &wanted {
        let plain = name.rsplit(':').next().unwrap_or(name);
        let Some(version) = installed.get(plain) else {
            return Err(refused(format!(
                "`{}` is not installed, so there is nothing to remove. `installed` lists what is.",
                word(plain, 80)
            )));
        };
        text.push_str(&format!("{} {}\n", word(plain, 80), word(version, 40)));
        programs.push((plain.to_string(), version.clone()));
        let kept = world
            .pick(plain, None)
            .ok()
            .and_then(|entry| facts_of(caller, &world, entry).ok())
            .map(|facts| facts.keeps);
        match kept {
            Some(list) => stays.extend(list.iter().map(|keep| word(keep, 80))),
            None => text.push_str(&format!("Recipe could not say which folders {} keeps.\n", word(plain, 60))),
        }
    }
    stays.sort();
    stays.dedup();
    if stays.is_empty() {
        text.push_str("No folder of it stays.\n");
    } else {
        text.push_str(&format!("Folders that stay: {}.\n", stays.iter().take(6).cloned().collect::<Vec<_>>().join(", ")));
    }
    text.push_str(if only_program {
        "Its downloads and build material stay.\n"
    } else {
        "Its downloads and build material go too.\n"
    });
    text.push_str(&format!(
        "Command: recipe remove {}{}",
        wanted.iter().map(|name| name.rsplit(':').next().unwrap_or(name)).collect::<Vec<_>>().join(" "),
        if only_program { " --keep" } else { "" }
    ));
    Ok(Plan {
        op,
        args,
        question: Some(question(text, "Remove", "Do not remove")?),
        approvals: Vec::new(),
        programs,
        nothing: None,
        left_out: Vec::new(),
    })
}

/// A plain question for the operations that are not about programs.
fn plan_simple(op: &'static Op, args: Value, text: String, yes: &str, no: &str) -> Result<Plan, Stop> {
    Ok(Plan {
        op,
        args,
        question: Some(question(text, yes, no)?),
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    })
}

fn plan_source(caller: &Caller, op: &'static Op, args: Value) -> Result<Plan, Stop> {
    let here = mcp::system();
    let one = |key: &str| args.get(key).and_then(Value::as_str).map(|text| word(text, 300));
    match op.name {
        "recipe.source-add" => {
            let (what, command) = match (one("address"), one("folder")) {
                (Some(address), None) => (format!("Address: {address}"), format!("recipe source add {address}")),
                (None, Some(folder)) => (format!("Folder: {folder}"), format!("recipe source add --path {folder}")),
                _ => return Err(bad("`add` needs an `address` or a `folder`, one of the two.")),
            };
            plan_simple(
                op,
                args,
                format!("Add a source of recipes in the container {here}:\n{what}\nRecipes from it can then be found and installed. Each install is asked about again, and says that the recipe is from this source.\nCommand: {command}"),
                "Add it",
                "Do not add it",
            )
        }
        "recipe.source-remove" => {
            let name = one("name").unwrap_or_default();
            let _ = caller;
            plan_simple(
                op,
                args,
                format!("Remove the source of recipes {name} in the container {here}.\nPrograms already installed from it stay.\nCommand: recipe source remove {name}"),
                "Remove it",
                "Do not remove it",
            )
        }
        _ => Err(bad("That is not a change of sources.")),
    }
}

/// The plan of any change of the table that a tool or a page may ask for.
fn plan_op(caller: &Caller, op: &'static Op, args: &Value) -> Result<Plan, Stop> {
    let one = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_string);
    let many = |key: &str| -> Vec<String> {
        args.get(key)
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default()
    };
    if args.get("place").and_then(Value::as_str) == Some("everyone") {
        return Err(ops::needs_admin(caller.options.admin_at.as_deref()).into());
    }
    // Every name the operation takes is checked before a recipe is read.
    let checked = ops::check(op, args, caller.side.by())?;
    let args = checked.args();
    match op.name {
        "recipe.install" => plan_fetch(caller, op, Verb::Install, args.clone(), vec![text_of(&args, "name")]),
        "recipe.download" => plan_fetch(caller, op, Verb::Download, args.clone(), vec![text_of(&args, "name")]),
        "recipe.build" => plan_fetch(caller, op, Verb::Build, args.clone(), vec![text_of(&args, "name")]),
        "recipe.install-many" => plan_fetch(caller, op, Verb::Install, args.clone(), texts_of(&args, "names")),
        "recipe.update" => plan_update(caller, op, texts_of(&args, "names"), Some(&args)),
        "recipe.remove" => plan_remove(caller, op, args.clone(), vec![text_of(&args, "name")], args["only_program"].as_bool() == Some(true)),
        "recipe.remove-many" => plan_remove(caller, op, args.clone(), texts_of(&args, "names"), args["only_program"].as_bool() == Some(true)),
        "recipe.source-add" | "recipe.source-remove" => plan_source(caller, op, args),
        "recipe.remove-image" => plan_simple(
            op,
            args,
            format!("Delete the build image in the container {}:\nRecipe's cached image for building programs. It is downloaded again when a recipe needs it.\nCommand: recipe runtime remove", mcp::system()),
            "Delete it",
            "Do not delete it",
        ),
        "recipe.cleanup" | "recipe.cleanup-logs" | "recipe.refresh" => Ok(Plan {
            op,
            args,
            question: None,
            approvals: Vec::new(),
            programs: Vec::new(),
            nothing: None,
            left_out: Vec::new(),
        }),
        other => {
            let _ = (one("name"), many("names"));
            Err(bad(format!(
                "`{}` is not a change a page may ask for here.",
                word(other, 60)
            )))
        }
    }
}

/// What came of asking, and doing.
struct Started {
    run: Option<String>,
    answer: Option<Value>,
    confirmed: ConfirmedBy,
    pass: Option<String>,
}

fn go(caller: &Caller, tool: &'static str, plan: &Plan, pass: Option<String>) -> Result<Started, Stop> {
    let binding = Binding {
        tool,
        op: plan.op,
        args: plan.args.clone(),
        approvals: plan.approvals.clone(),
        pass,
    };
    let allowed = ask::need(plan.question.clone(), binding, caller)?;
    let confirmed = allowed.confirmed_by();
    let pass = allowed.new_pass().map(str::to_string);
    match allowed.carry_out()? {
        Done::Run(new) => Ok(Started { run: Some(new.run), answer: None, confirmed, pass }),
        Done::Answer(value) => Ok(Started { run: None, answer: Some(value), confirmed, pass }),
    }
}

fn confirmed_words(confirmed: ConfirmedBy) -> &'static str {
    match confirmed {
        ConfirmedBy::Person => "The person confirmed it.",
        ConfirmedBy::Host => "Your host's own approval was the only check: it could not show the person a question.",
        ConfirmedBy::Nobody => "",
    }
}

fn confirmed_name(confirmed: ConfirmedBy) -> &'static str {
    match confirmed {
        ConfirmedBy::Person => "person",
        ConfirmedBy::Host => "host",
        ConfirmedBy::Nobody => "nobody",
    }
}

/// How the run of a change that was just started is doing, when it ended at
/// once: a change that Recipe refused before it began says so.
fn quick(caller: &Caller, id: &str) -> Result<Option<Value>, Stop> {
    let look = run::read(id, u64::MAX, Duration::from_secs(3), &|| caller.host.cancelled())?;
    if look.run.running {
        return Ok(None);
    }
    let facts = run_facts(&look.run);
    if facts["state"] == "finished" {
        return Ok(Some(facts));
    }
    Err(Stop::Failed(Failure::new(
        FailureKind::Failed,
        format!("{} Run {id} has the details.", why_it_failed(&look.run)),
    )))
}

/// What went wrong with a run that did not finish, in words.
fn why_it_failed(listed: &ListedRun) -> String {
    let answer = listed.end.as_ref().and_then(|end| end.answer.as_ref());
    if let Some(answer) = answer {
        if answer["failure"]["kind"].as_str() == Some("not_approved") {
            return "The recipe changed after the person was asked, so Recipe started nothing and nothing was installed. Ask again with the same call.".to_string();
        }
        let failures: Vec<String> = answer["outcomes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|outcome| outcome["ok"].as_bool() == Some(false))
            .map(|outcome| format!("{}: {}", word(&text_of(outcome, "name"), 80), word(&text_of(outcome, "error"), 300)))
            .collect();
        if !failures.is_empty() {
            return format!("Not done. {}", failures.join(" "));
        }
    }
    match listed.end.as_ref() {
        Some(end) if end.signal.is_some() => "It was stopped.".to_string(),
        Some(end) => format!("It ended with exit code {}.", end.code.unwrap_or(-1)),
        None => "It was cut off.".to_string(),
    }
}

/// The answer of install, update and remove after a run began.
fn started_reply(
    caller: &Caller,
    plan: &Plan,
    started: Started,
    present: &str,
) -> Out {
    let Some(id) = started.run.clone() else {
        return Err(failed("The change did not start a run. This is a fault in this program."));
    };
    let ended = quick(caller, &id)?;
    let mut doc = Doc::new();
    let list: Vec<String> = plan
        .programs
        .iter()
        .map(|(name, version)| format!("{} {}", word(name, 80), word(version, 40)))
        .collect();
    doc.line(format!("{present} {}. Run {id}.", list.join(", ")));
    let said = confirmed_words(started.confirmed);
    if !said.is_empty() {
        doc.line(said);
    }
    if ended.is_some() {
        doc.line("It has already finished. `run_status` with this run says how it went.");
    } else {
        doc.line(format!("Next: `run_status` with run=\"{id}\" and wait_secs=45."));
    }
    if !plan.left_out.is_empty() {
        doc.line("Left out:");
        for each in &plan.left_out {
            doc.line(format!("- {}: {}", word(&text_of(each, "name"), 80), word(&text_of(each, "why"), 300)));
        }
    }
    let mut structured = json!({
        "runs": [id],
        "programs": plan.programs.iter().map(|(name, version)| json!({"name": name, "version": version})).collect::<Vec<_>>(),
        "confirmed_by": confirmed_name(started.confirmed),
    });
    if !plan.left_out.is_empty() {
        structured["left_out"] = json!(plan.left_out);
    }
    reply(doc, structured)
}

fn nothing_reply(plan: &Plan) -> Out {
    let mut doc = Doc::new();
    doc.line(plan.nothing.clone().unwrap_or_default());
    if !plan.left_out.is_empty() {
        doc.line("Left out:");
        for each in &plan.left_out {
            doc.line(format!("- {}: {}", word(&text_of(each, "name"), 80), word(&text_of(each, "why"), 300)));
        }
    }
    let mut structured = json!({"runs": [], "programs": [], "confirmed_by": "nobody"});
    if !plan.left_out.is_empty() {
        structured["left_out"] = json!(plan.left_out);
    }
    reply(doc, structured)
}

// ---------------------------------------------------------------- the changes

fn install(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "install", &["names"])?;
    let names = a.names("names", 10)?;
    if names.is_empty() {
        return Err(bad("`names` needs one to ten recipe names."));
    }
    let op = op_named(caller, "recipe.install-many")?;
    let plan = plan_fetch(caller, op, Verb::Install, json!({"names": names}), names.clone())?;
    if plan.nothing.is_some() {
        return nothing_reply(&plan);
    }
    let started = go(caller, "install", &plan, None)?;
    started_reply(caller, &plan, started, "Installing")
}

fn update(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "update", &["names"])?;
    let names = a.names("names", 10)?;
    let op = op_named(caller, "recipe.update")?;
    let plan = plan_update(caller, op, names, None)?;
    if plan.nothing.is_some() {
        return nothing_reply(&plan);
    }
    let started = go(caller, "update", &plan, None)?;
    started_reply(caller, &plan, started, "Updating")
}

fn remove(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "remove", &["names", "keep_files"])?;
    let names = a.names("names", 10)?;
    if names.is_empty() {
        return Err(bad("`names` needs one to ten program names."));
    }
    let keep = a.flag("keep_files")?;
    let plan = if names.len() == 1 {
        let op = op_named(caller, "recipe.remove")?;
        plan_remove(caller, op, json!({"place": "me", "name": names[0], "only_program": keep}), names, keep)?
    } else {
        let op = op_named(caller, "recipe.remove-many")?;
        plan_remove(caller, op, json!({"names": names, "only_program": keep}), names, keep)?
    };
    let started = go(caller, "remove", &plan, None)?;
    started_reply(caller, &plan, started, "Removing")
}

fn change_sources(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "change_sources", &["action", "address", "folder", "name"])?;
    let (op, change) = match a.need("action")? {
        "add" => {
            let mut change = Map::new();
            for key in ["address", "folder"] {
                if let Some(text) = a.text(key)? {
                    change.insert(key.to_string(), json!(text));
                }
            }
            ("recipe.source-add", Value::Object(change))
        }
        "remove" => ("recipe.source-remove", json!({"name": a.need("name")?})),
        "refresh" => {
            let mut change = Map::new();
            if let Some(name) = a.text("name")? {
                change.insert("source".to_string(), json!(name));
            }
            ("recipe.refresh", Value::Object(change))
        }
        _ => return Err(bad("`action` is `add`, `remove` or `refresh`.")),
    };
    let op = op_named(caller, op)?;
    let plan = plan_op(caller, op, &change)?;
    let started = go(caller, "change_sources", &plan, None)?;
    run_only(caller, started, "Changing the sources.")
}

fn clean_up(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "clean_up", &["what", "name"])?;
    let (op, change) = match a.need("what")? {
        what @ ("downloads" | "build") => {
            let mut change = Map::new();
            change.insert("what".to_string(), json!(what));
            if let Some(name) = a.text("name")? {
                change.insert("name".to_string(), json!(name));
            }
            ("recipe.cleanup", Value::Object(change))
        }
        "logs" => ("recipe.cleanup-logs", json!({})),
        _ => return Err(bad("`what` is `downloads`, `build` or `logs`.")),
    };
    let op = op_named(caller, op)?;
    let plan = plan_op(caller, op, &change)?;
    let started = go(caller, "clean_up", &plan, None)?;
    run_only(caller, started, "Cleaning up.")
}

/// `{run}` and what to do next.
fn run_only(caller: &Caller, started: Started, present: &str) -> Out {
    let Some(id) = started.run else {
        return Err(failed("The change did not start a run. This is a fault in this program."));
    };
    let ended = quick(caller, &id)?;
    let mut doc = Doc::new();
    doc.line(format!("{present} Run {id}."));
    let said = confirmed_words(started.confirmed);
    if !said.is_empty() {
        doc.line(said);
    }
    doc.line(if ended.is_some() {
        "It has already finished.".to_string()
    } else {
        format!("Next: `run_status` with run=\"{id}\" and wait_secs=45.")
    });
    reply(doc, json!({"run": id}))
}

// ---------------------------------------------------------------- the commands

fn run_command(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "run_command", &["command", "folder", "input", "wait_secs", "pass"])?;
    let command = a.need("command")?.to_string();
    let wait = a.number("wait_secs", 0, 45)?.unwrap_or(20);
    let mut change = Map::new();
    change.insert("command".to_string(), json!(command));
    if let Some(folder) = a.text("folder")? {
        change.insert("folder".to_string(), json!(folder));
    }
    if let Some(input) = a.text("input")? {
        change.insert("input".to_string(), json!(input));
    }
    let op = op_named(caller, "command.run")?;
    let change = Value::Object(change);
    // The same checks as the run's, before anybody is asked.
    let checked = ops::check(op, &change, By::Agent)?;
    let folder = checked
        .text("folder")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(container::default_folder);
    if !folder.is_dir() {
        return Err(bad(format!(
            "The folder {} is not here. Leave `folder` out, or name one that exists.",
            word(&folder.display().to_string(), 200)
        )));
    }
    let home = container::home_dir();
    let mut text = format!(
        "Run in the container {}, as {}, in {}:\n{}\n",
        mcp::system(),
        account_name(),
        word(&folder.display().to_string(), 200),
        command
    );
    let work = std::path::Path::new("/work");
    if work.is_dir() && !folder.starts_with(work) && !home.starts_with(work) {
        text.push_str(&format!(
            "It can read and change everything in {} and /work, and reach the network.",
            word(&home.display().to_string(), 120)
        ));
    } else {
        text.push_str(&format!(
            "It can read and change everything in {}, and reach the network.",
            word(&home.display().to_string(), 120)
        ));
    }
    let plan = Plan {
        op,
        args: change,
        question: Some(question(text, "Run this one", "Do not run it")?),
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let pass = a.text("pass")?.map(str::to_string);
    let started = go(caller, "run_command", &plan, pass)?;
    let Some(id) = started.run.clone() else {
        return Err(failed("The command did not start a run. This is a fault in this program."));
    };
    let mut view = run_view(caller, &id, None, Duration::from_secs(wait))?;
    let mut doc = Doc::new();
    if let Some(pass) = &started.pass {
        doc.line(format!(
            "The person allowed every command for one hour. Send this pass with your next `run_command` and `write_file` calls: {pass}"
        ));
        view.structured["pass"] = json!(pass);
    }
    doc.line(view.text);
    reply(doc, view.structured)
}

fn account_name() -> String {
    crate::account::user_info(crate::account::euid())
        .map(|info| word(&info.name, 40))
        .unwrap_or_else(|| crate::account::euid().to_string())
}

fn write_file(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "write_file", &["path", "text", "expect_sha256", "pass"])?;
    let path = a.need("path")?.to_string();
    let text = a.need("text")?.to_string();
    let expect = a.text("expect_sha256")?.map(str::to_string);
    let op = op_named(caller, "files.write")?;
    let mut change = Map::new();
    change.insert("path".to_string(), json!(path));
    change.insert("text".to_string(), json!(text));
    if let Some(expect) = &expect {
        change.insert("expect_sha256".to_string(), json!(expect));
    }
    let change = Value::Object(change);
    let checked = ops::check(op, &change, By::Agent)?;
    let expect = checked.text("expect_sha256").map(str::to_string);
    // What would be refused is refused before anybody is asked.
    let plan = container::write_plan(&path, expect.as_deref())?;
    let mut ask = format!(
        "Write the file {} in the container {}, as {} ({} bytes).\n",
        word(&plan.at.display().to_string(), 300),
        mcp::system(),
        account_name(),
        text.len()
    );
    ask.push_str(match &plan.replaces {
        Some(old) => format!("It replaces the file that is there now (sha256 {}…).\n", &old[..12.min(old.len())]),
        None => "No file is there now.\n".to_string(),
    }.as_str());
    let begins: String = text.chars().take(240).collect();
    ask.push_str("It begins:\n");
    ask.push_str(begins.trim_end());
    let plan = Plan {
        op,
        args: change,
        question: Some(question(ask, "Write it", "Do not write it")?),
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let pass = a.text("pass")?.map(str::to_string);
    let started = go(caller, "write_file", &plan, pass)?;
    let wrote = started.answer.clone().unwrap_or(Value::Null);
    let mut doc = Doc::new();
    if let Some(pass) = &started.pass {
        doc.line(format!(
            "The person allowed every command and file for one hour. Send this pass with your next `run_command` and `write_file` calls: {pass}"
        ));
    }
    doc.line(format!(
        "Wrote {} ({} bytes, sha256 {}). {}",
        word(&text_of(&wrote, "path"), 300),
        wrote["bytes"].as_u64().unwrap_or(0),
        text_of(&wrote, "sha256"),
        if wrote["replaced"].as_bool() == Some(true) { "It replaced the file that was there." } else { "It is a new file." }
    ));
    doc.line("Send that sha256 as `expect_sha256` if you write this file again.");
    let mut structured = json!({
        "path": wrote["path"], "bytes": wrote["bytes"], "sha256": wrote["sha256"],
    });
    if let Some(pass) = started.pass {
        structured["pass"] = json!(pass);
    }
    reply(doc, structured)
}

fn stop_run(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "stop_run", &["run"])?;
    let id = a.need("run")?;
    match run::stop(id) {
        Ok(()) => {}
        // Already over is an answer too.
        Err(failure) if failure.kind == FailureKind::Gone && run::valid_run_id(id) => {}
        Err(failure) => return Err(failure.into()),
    }
    let look = run::read(id, u64::MAX, Duration::from_secs(4), &|| caller.host.cancelled())?;
    let facts = run_facts(&look.run);
    let state = text_of(&facts, "state");
    let mut doc = Doc::new();
    doc.line(if look.run.running {
        format!("Run {id} was told to stop, and has not ended yet. `run_status` shows when it has.")
    } else {
        format!("Run {id} is {state}.")
    });
    reply(doc, json!({"run": id, "state": if look.run.running { "stopping".to_string() } else { state }}))
}

// ----------------------------------------------------------------- run status

/// The state, step and result of a run, from its record and its events.
fn run_facts(listed: &ListedRun) -> Value {
    let record = &listed.record;
    let state = if listed.running {
        "running"
    } else {
        match &listed.end {
            Some(end) if end.signal.is_some() => "stopped",
            Some(end) if end.code == Some(0) => "finished",
            Some(end) if end.code == Some(143) || end.code == Some(130) => "stopped",
            Some(_) => "failed",
            None => "cut off",
        }
    };
    let mut facts = json!({
        "run": record.id,
        "title": record.title,
        "command": record.command,
        "state": state,
        "by": record.by,
    });
    if let Some(end) = &listed.end {
        if record.op == "command.run" {
            if let Some(code) = end.code {
                facts["exit_code"] = json!(code);
            }
        }
        if let Some(answer) = &end.answer {
            if let Some(outcomes) = answer["outcomes"].as_array() {
                facts["result"] = json!({"outcomes": outcomes.iter().map(|outcome| json!({
                    "name": outcome["name"], "ok": outcome["ok"], "changed": outcome["changed"],
                    "version": outcome["version"], "error": outcome["error"],
                })).collect::<Vec<_>>()});
            }
        }
    }
    if state == "failed" {
        facts["why"] = json!(why_it_failed(listed));
    }
    facts
}

/// The step and progress a Recipe run's events say, from the whole of its
/// output. Only Recipe's own runs are read this way: a command's output is
/// text, however it looks.
fn step_of(listed: &ListedRun) -> (Option<String>, Option<Value>) {
    if !listed.record.op.starts_with("recipe.") {
        return (None, None);
    }
    let mut step = None;
    let mut progress = None;
    let mut from = 1;
    for _ in 0..40 {
        let Ok(look) = run::read(&listed.record.id, from, Duration::ZERO, &|| false) else {
            break;
        };
        for line in &look.lines {
            if let OutputLine::Event { event, .. } = line {
                match event["event"].as_str() {
                    Some("step") => {
                        step = Some(format!(
                            "{}: {} {}",
                            word(&text_of(event, "recipe"), 80),
                            word(&text_of(event, "step"), 40),
                            word(&text_of(event, "status"), 20)
                        ));
                        progress = None;
                    }
                    Some("fetch") => {
                        let (bytes, total) = (event["bytes"].as_u64().unwrap_or(0), event["total"].as_u64().unwrap_or(0));
                        if total > 0 {
                            progress = Some(json!({"percent": (bytes * 100 / total).min(100), "bytes": bytes, "total": total}));
                        }
                    }
                    _ => {}
                }
            }
        }
        if !look.more {
            break;
        }
        from = look.next;
    }
    (step, progress)
}

/// One line of a run as words; events that only count are left out.
fn render_line(line: &OutputLine) -> Option<(u64, String)> {
    match line {
        OutputLine::Text { n, text, .. } => Some((*n, text.clone())),
        OutputLine::Event { n, event, .. } => match event["event"].as_str() {
            Some("step") => Some((
                *n,
                format!(
                    "{}: {} {}",
                    text_of(event, "recipe"),
                    text_of(event, "step"),
                    text_of(event, "status")
                ),
            )),
            Some("failed") => Some((*n, format!("Failed: {}", text_of(event, "reason")))),
            Some("plan") => {
                let names: Vec<String> = event["recipes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|recipe| text_of(recipe, "name"))
                    .collect();
                (!names.is_empty()).then(|| (*n, format!("Plan: {}", names.join(", "))))
            }
            _ => None,
        },
    }
}

/// A run, as words and JSON. Without `after` the newest lines are shown and
/// it waits for the run to end; with it, the lines after it, and it waits for
/// news.
fn run_view(caller: &Caller, id: &str, after: Option<u64>, wait: Duration) -> Out {
    if !run::valid_run_id(id) {
        return Err(bad("That is not a run's number. `run_status` without `run` lists them."));
    }
    let cancelled = || caller.host.cancelled();
    let (listed, shown, next, more) = match after {
        Some(after) => {
            let look = run::read(id, after + 1, wait, &cancelled)?;
            let shown: Vec<(u64, String)> = look.lines.iter().filter_map(render_line).collect();
            (look.run, shown, after, look.more)
        }
        None => {
            // Wait for the end; then the newest lines.
            let look = run::read(id, u64::MAX, wait, &cancelled)?;
            let mut all: Vec<(u64, String)> = Vec::new();
            let mut from = 1;
            for _ in 0..60 {
                let page = run::read(id, from, Duration::ZERO, &|| false)?;
                all.extend(page.lines.iter().filter_map(render_line));
                if !page.more {
                    break;
                }
                from = page.next;
            }
            let _ = look.run;
            let next = all.last().map_or(0, |(n, _)| *n);
            let listed = run::read(id, u64::MAX, Duration::ZERO, &|| false)?.run;
            let keep = all.len().saturating_sub(40);
            let skipped = keep > 0;
            let shown = all.split_off(keep);
            let _ = skipped;
            (listed, shown, next, false)
        }
    };
    let mut facts = run_facts(&listed);
    let (step, progress) = step_of(&listed);
    if let Some(step) = &step {
        facts["step"] = json!(step);
    }
    if let Some(progress) = &progress {
        facts["progress"] = progress.clone();
    }
    let mut body = String::new();
    let mut taken = Vec::new();
    for (n, line) in &shown {
        let mut line = line.clone();
        if line.chars().count() > 400 {
            line = line.chars().take(400).collect::<String>() + "…";
        }
        if body.len() + line.len() > LINES_MAX {
            break;
        }
        body.push_str(&line);
        body.push('\n');
        taken.push((*n, line));
    }
    let more = more || taken.len() < shown.len();
    let next = taken.last().map_or(next, |(n, _)| *n);
    facts["lines"] = json!(taken.iter().map(|(n, text)| json!({"n": n, "text": text})).collect::<Vec<_>>());
    facts["next"] = json!(next);
    facts["more"] = json!(more);
    let state = text_of(&facts, "state");
    let mut doc = Doc::new();
    let mut head = format!("Run {}: {}. {}", id, word(&listed.record.title, 120), state_words(&facts, &listed));
    if let Some(step) = &step {
        head.push_str(&format!(" Step: {step}."));
    }
    if let Some(percent) = progress.as_ref().and_then(|progress| progress["percent"].as_u64()) {
        head.push_str(&format!(" {percent}% of the download."));
    }
    doc.line(head);
    if !body.is_empty() {
        let origin = if listed.record.op == "command.run" { "the output of the command" } else { "Recipe's output for this run" };
        doc.quoted(origin, &body, LINES_MAX);
    }
    if state == "running" {
        doc.line(format!("Next: `run_status` with run=\"{id}\", after={next} and wait_secs=45 for news."));
    } else if more {
        doc.line(format!("More lines: `run_status` with run=\"{id}\" and after={next}."));
    }
    if let Some(outcomes) = facts["result"]["outcomes"].as_array() {
        for outcome in outcomes {
            let name = word(&text_of(outcome, "name"), 80);
            if outcome["ok"].as_bool() == Some(true) {
                let changed = if outcome["changed"].as_bool() == Some(false) { " (it was there already)" } else { "" };
                doc.line(format!("{name} {}: done{changed}.", word(&text_of(outcome, "version"), 40)));
            } else {
                doc.line(format!("{name}: failed. {}", word(&text_of(outcome, "error"), 300)));
            }
        }
    }
    reply(doc, facts)
}

fn state_words(facts: &Value, listed: &ListedRun) -> String {
    match facts["state"].as_str() {
        Some("running") => "It is still running.".to_string(),
        Some("finished") => match facts["exit_code"].as_i64() {
            Some(code) => format!("It ended with exit code {code}."),
            None => "It finished.".to_string(),
        },
        Some("stopped") => "It was stopped.".to_string(),
        Some("failed") => match facts["exit_code"].as_i64() {
            Some(code) => format!("It ended with exit code {code}."),
            None => word(&why_it_failed(listed), 400),
        },
        _ => "It was cut off, for instance by a restart of the container, and nobody knows how far it got.".to_string(),
    }
}

fn run_status(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "run_status", &["run", "after", "wait_secs"])?;
    let wait = Duration::from_secs(a.number("wait_secs", 0, 45)?.unwrap_or(0));
    match a.text("run")? {
        Some(id) => run_view(caller, id, a.number("after", 0, u64::MAX / 2)?, wait),
        None => {
            let runs = run::list();
            let mut doc = Doc::new();
            let shown: Vec<&ListedRun> = runs.iter().take(20).collect();
            if shown.is_empty() {
                doc.line("There are no runs yet.");
            } else {
                doc.line(format!("The newest {} runs, newest first:", shown.len()));
            }
            let mut list = Vec::new();
            for each in &shown {
                let facts = run_facts(each);
                doc.line(format!(
                    "- {}: {} ({})",
                    each.record.id,
                    word(&each.record.title, 100),
                    text_of(&facts, "state")
                ));
                list.push(json!({"run": each.record.id, "title": each.record.title, "state": facts["state"], "by": each.record.by}));
            }
            if !shown.is_empty() {
                doc.line("`run_status` with a run's number follows it.");
            }
            reply(doc, json!({"runs": list}))
        }
    }
}

// ----------------------------------------------------------------- the reads

fn find_recipes(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "find_recipes", &["words", "category", "all", "after"])?;
    let words: Vec<String> = a
        .text("words")?
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let category = a.text("category")?.map(str::to_lowercase);
    let all = a.flag("all")?;
    let after = a.text("after")?;
    let list = read(caller, "recipe.list", json!({}))?;
    let mut matched: Vec<&Value> = list["recipes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| {
            let here = entry["runs_here"].as_bool() == Some(true) && entry["account_reason"].is_null();
            all || here
        })
        .filter(|entry| {
            category.as_deref().is_none_or(|wanted| {
                entry["about"]["category"].as_str().is_some_and(|c| c.to_lowercase() == wanted)
            })
        })
        .filter(|entry| {
            let haystack = format!(
                "{} {} {} {}",
                text_of(entry, "name"),
                text_of(entry, "description"),
                text_of(&entry["about"], "category"),
                texts_of(&entry["about"]["adds"], "programs").join(" ")
            )
            .to_lowercase();
            words.iter().all(|each| haystack.contains(each))
        })
        .collect();
    matched.sort_by_key(|entry| (text_of(entry, "name"), text_of(entry, "source")));
    let found = matched.len();
    if let Some(after) = after {
        matched.retain(|entry| text_of(entry, "name").as_str() > after);
    }
    let left = matched.len();
    let page: Vec<&Value> = matched.into_iter().take(PAGE).collect();
    let mut categories: BTreeMap<String, usize> = BTreeMap::new();
    if words.is_empty() && category.is_none() && after.is_none() {
        for entry in list["recipes"].as_array().into_iter().flatten() {
            let here = entry["runs_here"].as_bool() == Some(true) && entry["account_reason"].is_null();
            if all || here {
                *categories.entry(word(&text_of(&entry["about"], "category"), 40)).or_default() += 1;
            }
        }
    }
    let mut structured_list = Vec::new();
    let mut block = String::new();
    for entry in &page {
        let why_not = entry["account_reason"]
            .as_str()
            .or_else(|| entry["not_runnable_reason"].as_str())
            .filter(|_| entry["account_reason"].is_string() || entry["runs_here"].as_bool() == Some(false))
            .map(|reason| reason.lines().next().unwrap_or(reason).to_string());
        let installed = entry["state"].as_str() == Some("installed");
        let name = text_of(entry, "name");
        let source = text_of(entry, "source");
        let mut item = json!({
            "name": name, "version": text_of(entry, "version"), "description": word(&text_of(entry, "description"), 160),
            "category": text_of(&entry["about"], "category"), "installed": installed, "source": source,
        });
        block.push_str(&format!(
            "{}{} {}{} - {}",
            if source.is_empty() || source == "levitate" { String::new() } else { format!("{source}:") },
            word(&name, 80),
            word(&text_of(entry, "version"), 30),
            if installed { " [installed]" } else { "" },
            word(&text_of(entry, "description"), 160)
        ));
        if let Some(why) = &why_not {
            block.push_str(&format!(" (cannot run here: {})", word(why, 200)));
            item["why_not"] = json!(why);
        }
        block.push('\n');
        structured_list.push(item);
    }
    let mut doc = Doc::new();
    doc.line(format!(
        "{found} recipe{} {}{}.{}",
        if found == 1 { "" } else { "s" },
        if all { "match" } else { "that can run here match" },
        if words.is_empty() { String::new() } else { format!(" \"{}\"", word(&words.join(" "), 80)) },
        if page.is_empty() { String::new() } else { format!(" Showing {}.", page.len()) }
    ));
    if !block.is_empty() {
        doc.quoted("the descriptions of recipes", &block, 7_000);
    }
    let mut structured = json!({"found": found, "recipes": structured_list});
    if left > page.len() {
        let last = text_of(page.last().copied().unwrap_or(&Value::Null), "name");
        doc.line(format!("{} more. Continue with `after`=\"{last}\", or add words to narrow it.", left - page.len()));
        structured["more"] = json!({"after": last, "left": left - page.len()});
    }
    if !categories.is_empty() {
        let shown: Vec<String> = categories.iter().take(12).map(|(name, count)| format!("{name} ({count})")).collect();
        doc.line(format!("Categories: {}.", shown.join(", ")));
    }
    if !all && found > 0 {
        doc.line("`all` also lists the recipes that cannot run here, with the reason.");
    }
    doc.line("`read_recipe` says what a recipe may use; `install` asks the person.");
    reply(doc, structured)
}

fn read_recipe(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "read_recipe", &["name", "source", "text"])?;
    let name = a.need("name")?;
    let wanted = match a.text("source")? {
        Some(source) => format!("{source}:{name}"),
        None => name.to_string(),
    };
    let wanted = ops::qualified_name(&wanted).ok_or_else(|| bad("`name` or `source` is not a name Recipe takes."))?;
    let world = world(caller)?;
    let entry = world.pick(&wanted, None)?;
    let facts = facts_of(caller, &world, entry)?;
    // What is new compared with the installed version.
    let mut new_since: Option<Vec<String>> = None;
    if facts.installed_version.is_some() {
        let updates = read(caller, "recipe.updates", json!({"place": "me"})).unwrap_or(Value::Null);
        for update in updates["updates"].as_array().into_iter().flatten() {
            if update["name"].as_str() == Some(facts.name.as_str()) {
                new_since = update["changes"].as_array().map(|list| list.iter().map(change_words).collect());
            }
        }
    }
    let recipe_text = if a.flag("text")? {
        match read(caller, "recipe.read", json!({"name": wanted})) {
            Ok(Value::String(text)) => Some(text),
            Ok(_) | Err(Stop::Failed(_)) => None,
            Err(other) => return Err(other),
        }
    } else {
        None
    };
    let hosts: Vec<String> = facts.hosts.iter().map(|host| host_words(host)).collect();
    let mut doc = Doc::new();
    doc.line(format!(
        "{} {}, from {}. {}",
        word(&facts.name, 80),
        word(&facts.version, 40),
        source_words(&facts),
        match &facts.installed_version {
            Some(version) => format!("Installed here: {}.", word(version, 40)),
            None => "Not installed here.".to_string(),
        }
    ));
    if let Some(why) = &facts.why_not {
        doc.line(format!("It cannot run in this container. Recipe says: {}", word(why, 300)));
    }
    let mut written = String::new();
    if !facts.details.is_empty() {
        written.push_str(&facts.details);
        written.push('\n');
    }
    if !facts.homepage.is_empty() {
        written.push_str(&format!("Homepage: {}\n", facts.homepage));
    }
    if !facts.license.is_empty() {
        written.push_str(&format!("Licence: {}\n", facts.license));
    }
    if !written.is_empty() {
        doc.quoted(&format!("the recipe of {}", word(&facts.name, 60)), &written, 2_500);
    }
    if !facts.programs.is_empty() {
        doc.line(format!("It adds the commands: {}.", facts.programs.iter().map(|each| word(each, 60)).collect::<Vec<_>>().join(", ")));
    }
    if !facts.keeps.is_empty() {
        doc.line(format!("It keeps, also after removing: {}.", facts.keeps.iter().map(|each| word(each, 80)).collect::<Vec<_>>().join(", ")));
    }
    doc.line("What its installation may use (it does not limit the program afterwards):");
    doc.line(format!(
        "- Network: {}.",
        if hosts.is_empty() { "none".to_string() } else { hosts.join(", ") }
    ));
    if let Some(max) = facts.download_max {
        doc.line(format!("- Download: up to {}.", bytes_words(max)));
    }
    if let Some(memory) = facts.memory_mib {
        doc.line(format!("- Memory: up to {}.", bytes_words(memory * 1024 * 1024)));
    }
    if let Some(time) = facts.timeout_secs {
        doc.line(format!("- Time: up to {}.", seconds_words(time)));
    }
    doc.line(if facts.in_ginux { "- It starts programs while it installs, in Ginux." } else { "- It starts no program while it installs." });
    match &new_since {
        Some(list) if !list.is_empty() => {
            doc.line(format!("New compared with the installed version: {}.", list.join("; ")));
        }
        Some(_) => {
            doc.line("Compared with the installed version it asks for nothing new.");
        }
        None => {}
    }
    if let Some(text) = &recipe_text {
        doc.quoted(&format!("the text of the recipe {}", word(&facts.name, 60)), text, 6_000);
    }
    doc.line("`install` with this name asks the person.");
    let mut structured = json!({
        "name": facts.name, "version": facts.version, "source": facts.source, "sha256": facts.sha256,
        "does": facts.details, "programs": facts.programs, "keeps": facts.keeps,
        "homepage": facts.homepage, "license": facts.license, "category": facts.category,
        "description": facts.description,
        "uses": {
            "hosts": hosts, "download_max": facts.download_max, "memory": facts.memory_mib.map(|mib| mib * 1024 * 1024),
            "time": facts.timeout_secs, "starts_programs": facts.in_ginux,
        },
    });
    if let Some(why) = &facts.why_not {
        structured["why_not"] = json!(why);
    }
    if let Some(list) = new_since {
        structured["new_since_installed"] = json!(list);
    }
    if let Some(text) = recipe_text {
        structured["recipe_text"] = json!(clean::clean(&text, 6_000));
    }
    reply(doc, structured)
}

fn installed(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "installed", &["upstream"])?;
    let list = read(caller, "recipe.installed", json!({"place": "me"}))?;
    let updates = read(caller, "recipe.updates", json!({"place": "me"})).unwrap_or(Value::Null);
    let upstream = if a.flag("upstream")? {
        Some(read(caller, "recipe.upstream", json!({}))?)
    } else {
        None
    };
    let mut asks: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for update in updates["updates"].as_array().into_iter().flatten() {
        let name = text_of(update, "name");
        if update["changes_known"].as_bool() == Some(false) {
            asks.insert(name, vec!["what is new is not known".to_string()]);
        } else if let Some(changes) = update["changes"].as_array().filter(|changes| !changes.is_empty()) {
            asks.insert(name, changes.iter().map(change_words).collect());
        }
    }
    let mut programs = Vec::new();
    let mut block = String::new();
    let packages = list["packages"].as_array().cloned().unwrap_or_default();
    for package in packages.iter().take(60) {
        let name = text_of(package, "name");
        let mut item = json!({"name": name, "version": text_of(package, "version")});
        block.push_str(&format!("{} {}", word(&name, 80), word(&text_of(package, "version"), 40)));
        if let Some(to) = package["update"]["to"].as_str() {
            item["update"] = json!({"to": to});
            block.push_str(&format!(" - update to {}", word(to, 40)));
            if let Some(list) = asks.get(&name) {
                item["asks_more"] = json!(list);
                block.push_str(&format!(", asks for more: {}", list.iter().take(3).cloned().collect::<Vec<_>>().join("; ")));
            }
        }
        if let Some(rows) = upstream.as_ref().and_then(|up| up["upstream"].as_array()) {
            if let Some(row) = rows.iter().find(|row| row["name"].as_str() == Some(name.as_str()) && row["newer"].as_bool() == Some(true)) {
                let latest = text_of(row, "latest");
                block.push_str(&format!(" - upstream has {}", word(&latest, 40)));
                item["newer_upstream"] = json!(latest);
            }
        }
        block.push('\n');
        programs.push(item);
    }
    let mut doc = Doc::new();
    let waiting = programs.iter().filter(|item| item.get("update").is_some()).count();
    doc.line(format!(
        "{} program{} installed. {} {}.",
        packages.len(),
        if packages.len() == 1 { "" } else { "s" },
        waiting,
        if waiting == 1 { "has an update" } else { "have updates" }
    ));
    if !block.is_empty() {
        doc.quoted("the recipes of the installed programs", &block, 6_000);
    }
    if packages.len() > 60 {
        doc.line(format!("{} more are not listed.", packages.len() - 60));
    }
    if waiting > 0 {
        doc.line("`update` without names updates those that ask for nothing new.");
    }
    reply(doc, json!({"programs": programs}))
}

fn read_file(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "read_file", &["path", "from_line", "lines"])?;
    let path = a.need("path")?;
    let mut request = json!({"path": path});
    if let Some(from) = a.number("from_line", 1, u64::MAX / 2)? {
        request["from_line"] = json!(from);
    }
    if let Some(lines) = a.number("lines", 1, 2_000)? {
        request["lines"] = json!(lines);
    }
    let answer = read(caller, "files.read", request)?;
    let mut doc = Doc::new();
    let at = word(&text_of(&answer, "path"), 300);
    match answer["kind"].as_str() {
        Some("file") if answer["binary"].as_bool() == Some(true) => {
            doc.line(format!("{at} is a binary file of {} bytes. It is not shown. {}", answer["size"], text_of(&answer, "hint")));
        }
        Some("file") => {
            doc.line(format!(
                "{at}: {} bytes. Lines {} to {}.{}",
                answer["size"],
                answer["from_line"],
                answer["from_line"].as_u64().unwrap_or(1) + answer["lines"].as_u64().unwrap_or(0).saturating_sub(1),
                match answer["sha256"].as_str() {
                    Some(hash) => format!(" sha256 {hash} (send it as `expect_sha256` to replace this file)."),
                    None => " Too big to give its sha256.".to_string(),
                }
            ));
            doc.quoted(&format!("the file {at}"), &text_of(&answer, "text"), container::SHOWN_MAX);
            if let Some(next) = answer["more"]["from_line"].as_u64() {
                doc.line(format!("More: `read_file` with from_line={next}."));
            }
        }
        Some("folder") => {
            doc.line(format!("{at} is a folder with {} names.", answer["count"]));
            let mut block = String::new();
            for entry in answer["entries"].as_array().into_iter().flatten() {
                block.push_str(&text_of(entry, "name"));
                match entry["kind"].as_str() {
                    Some("folder") => block.push('/'),
                    Some("link") => block.push_str(&format!(" -> {}", text_of(entry, "leads_to"))),
                    Some("file") => block.push_str(&format!("  ({} bytes)", entry["size"])),
                    Some(other) => block.push_str(&format!("  ({other})")),
                    None => {}
                }
                block.push('\n');
            }
            doc.quoted(&format!("the names in {at}"), &block, 8_000);
            if answer["more"].is_object() {
                doc.line(format!("{} more names are not listed. {}", answer["more"]["left"], text_of(&answer["more"], "hint")));
            }
        }
        Some("link") => {
            doc.line(format!(
                "{at} is a link. It leads to {}. Links are not followed: ask for that place if you want it.",
                word(&text_of(&answer, "leads_to"), 300)
            ));
        }
        _ => {
            doc.line(format!("{at} is a {}. It is not opened.", word(&text_of(&answer, "what"), 40)));
        }
    }
    reply(doc, answer)
}

fn containerfile(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "containerfile", &["names", "from"])?;
    let mut request = Map::new();
    let names = a.names("names", 200)?;
    if !names.is_empty() {
        request.insert("names".to_string(), json!(names));
    }
    if let Some(from) = a.text("from")? {
        request.insert("from".to_string(), json!(from));
    }
    let answer = read(caller, "image.containerfile", Value::Object(request))?;
    let mut doc = Doc::new();
    doc.line("Here is the Containerfile. It installs the same programs; it builds nothing.");
    doc.quoted("the Containerfile recmcp made", &text_of(&answer, "text"), 6_000);
    doc.line(format!("Build it on the computer that has the engine: {}", text_of(&answer, "build_command")));
    for left in answer["left_out"].as_array().into_iter().flatten() {
        doc.line(format!("Left out: {}: {}", word(&text_of(left, "name"), 80), word(&text_of(left, "why"), 300)));
    }
    for note in texts_of(&answer, "unproven") {
        doc.line(format!("Not in it: {}", word(&note, 400)));
    }
    reply(
        doc,
        json!({
            "text": answer["text"], "build_command": answer["build_command"],
            "unproven": answer["unproven"], "left_out": answer["left_out"],
        }),
    )
}

fn container_tool(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "container", &["what"])?;
    let what = a.need("what")?;
    let mut doc = Doc::new();
    let mut structured;
    match what {
        "about" => {
            let about = read(caller, "container.about", json!({}))?;
            doc.line(format!(
                "This is the container {}: {} {}. Recipe and these tools work as {} (uid {}).",
                word(&text_of(&about, "name"), 60),
                word(&text_of(&about, "system"), 80),
                word(&text_of(&about, "version"), 40),
                word(&text_of(&about["account"], "name"), 40),
                about["account"]["uid"]
            ));
            let folders = &about["folders"];
            doc.line(format!(
                "Home: {}. {}Programs go to {}.{}",
                word(&text_of(folders, "home"), 200),
                if folders["work"].is_string() { "Project folder: /work. " } else { "" },
                word(&text_of(folders, "programs"), 200),
                match folders["free_bytes"].as_u64() {
                    Some(free) => format!(" {} free.", bytes_words(free)),
                    None => String::new(),
                }
            ));
            let listening = texts_of(&about["network"], "listening");
            doc.line(if listening.is_empty() {
                "Nothing listens for connections.".to_string()
            } else if listening.len() > 12 {
                format!(
                    "{} addresses listen for connections, among them: {}. `about` in the structured answer lists all.",
                    listening.len(),
                    listening.iter().take(12).cloned().collect::<Vec<_>>().join(", ")
                )
            } else {
                format!("Listening: {}.", listening.join(", "))
            });
            let going = about["runs_under_way"].as_array().cloned().unwrap_or_default();
            doc.line(if going.is_empty() {
                "No run is under way.".to_string()
            } else {
                format!(
                    "Runs under way: {}.",
                    going.iter().map(|each| format!("{} ({})", text_of(each, "run"), word(&text_of(each, "title"), 60))).collect::<Vec<_>>().join(", ")
                )
            });
            structured = about;
        }
        "storage" => {
            let storage = read(caller, "recipe.storage", json!({}))?;
            doc.line(format!("Recipe holds {} in all.", bytes_words(storage["total_bytes"].as_u64().unwrap_or(0))));
            for kind in storage["kinds"].as_array().into_iter().flatten() {
                let programs: Vec<String> = kind["programs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(5)
                    .map(|program| format!("{} {}", word(&text_of(program, "name"), 60), bytes_words(program["bytes"].as_u64().unwrap_or(0))))
                    .collect();
                doc.line(format!(
                    "- {}: {}{}{}",
                    word(&text_of(kind, "kind"), 40),
                    bytes_words(kind["bytes"].as_u64().unwrap_or(0)),
                    if programs.is_empty() { String::new() } else { format!(" ({})", programs.join(", ")) },
                    match kind["remove"].as_str() {
                        Some(command) if kind["removable"].as_bool() == Some(true) => format!(". Can go: {}", word(command, 120)),
                        _ => String::new(),
                    }
                ));
            }
            doc.line("`clean_up` deletes downloads, build leftovers and logs; `remove` deletes installed programs.");
            structured = storage;
        }
        "sources" => {
            let world = world(caller)?;
            doc.line(format!("{} source{} of recipes:", world.sources.len(), if world.sources.len() == 1 { "" } else { "s" }));
            let mut block = String::new();
            for source in &world.sources {
                block.push_str(&format!(
                    "{} ({}{}){}\n",
                    word(&text_of(source, "name"), 60),
                    word(&text_of(source, "kind"), 20),
                    match source["path"].as_str() { Some(path) => format!(", {}", word(path, 160)), None => String::new() },
                    match source["problem"].as_str() { Some(problem) => format!(" - problem: {}", word(problem, 200)), None => String::new() }
                ));
            }
            doc.quoted("the list of sources", &block, 4_000);
            doc.line("`change_sources` adds, removes or refreshes them.");
            structured = json!({"sources": world.sources});
        }
        "processes" => {
            let processes = read(caller, "container.processes", json!({}))?;
            doc.line(format!("{} processes run in this container.", processes["count"]));
            let mut block = String::new();
            for process in processes["processes"].as_array().into_iter().flatten().take(60) {
                block.push_str(&format!(
                    "{} {} {} {}\n",
                    process["pid"],
                    word(&text_of(process, "user"), 30),
                    text_of(process, "state"),
                    word(&text_of(process, "command"), 200)
                ));
            }
            doc.quoted("the command lines of the processes", &block, 8_000);
            for each in processes["runs"].as_array().into_iter().flatten() {
                doc.line(format!("Run under way: {} ({}).", text_of(each, "run"), word(&text_of(each, "title"), 80)));
            }
            structured = processes;
        }
        _ => return Err(bad("`what` is `about`, `storage`, `sources` or `processes`.")),
    }
    if let Some(map) = structured.as_object_mut() {
        map.insert("what".to_string(), json!(what));
    }
    reply(doc, structured)
}

// ---------------------------------------------------------------------- show

fn show(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "show", &["page", "name", "run", "path"])?;
    let page = a.need("page")?;
    let known = ["overview", "browse", "program", "installed", "run", "storage", "sources", "files", "processes", "image"];
    if !known.contains(&page) {
        return Err(bad(format!("`page` is one of: {}.", known.join(", "))));
    }
    let inner = match page {
        "overview" => {
            let about = container_tool(&json!({"what": "about"}), caller)?;
            let list = installed(&json!({}), caller)?;
            format!("{}\n{}", about.text, list.text.lines().next().unwrap_or(""))
        }
        "browse" => find_recipes(&json!({}), caller)?.text,
        "program" => {
            let name = a.text("name")?.ok_or_else(|| bad("The page `program` needs `name`."))?;
            read_recipe(&json!({"name": name}), caller)?.text
        }
        "installed" => installed(&json!({}), caller)?.text,
        "run" => {
            let run = a.text("run")?.ok_or_else(|| bad("The page `run` needs `run`."))?;
            run_view(caller, run, None, Duration::ZERO)?.text
        }
        "storage" => container_tool(&json!({"what": "storage"}), caller)?.text,
        "sources" => container_tool(&json!({"what": "sources"}), caller)?.text,
        "files" => read_file(&json!({"path": a.text("path")?.unwrap_or("~")}), caller)?.text,
        "processes" => container_tool(&json!({"what": "processes"}), caller)?.text,
        _ => containerfile(&json!({}), caller)?.text,
    };
    let summary = clean::clean(&inner, 2_500);
    let mut doc = Doc::new();
    doc.line(format!("The page {page} is open for the person, beside the chat or in it. In words it says:"));
    doc.line(&summary);
    reply(
        doc,
        json!({"page": page, "container": mcp::system(), "summary": summary}),
    )
}

// ------------------------------------------------------------- for the pages

fn page_args<'a>(arguments: &'a Value, tool: &str) -> Result<(String, Value), Stop> {
    let a = args(arguments, tool, &["op", "args"])?;
    let op = a.need("op")?.to_string();
    let inner = a.0.get("args").cloned().unwrap_or_else(|| json!({}));
    if !inner.is_object() {
        return Err(bad("`args` must be an object."));
    }
    Ok((op, inner))
}

fn page_answer(value: Value) -> Out {
    let structured = match value {
        Value::Object(_) => value,
        other => json!({"value": other}),
    };
    Ok(Reply {
        text: "The answer is for the page that asked.".to_string(),
        structured,
    })
}

fn page_read(arguments: &Value, caller: &Caller) -> Out {
    let (name, inner) = page_args(arguments, "page_read")?;
    match name.as_str() {
        "hello" => page_answer(json!({
            "shell": "mcp",
            "places": ["me"],
            "container": mcp::system(),
            "program": caller.surface.program,
            "version": caller.surface.version,
            "strict": caller.options.strict,
        })),
        "runs.list" => {
            let runs = run::list();
            page_answer(json!({"runs": runs.iter().take(50).collect::<Vec<_>>()}))
        }
        "run.read" => {
            let a = args(&inner, "run.read", &["run", "after", "wait_secs"])?;
            let id = a.need("run")?;
            let after = a.number("after", 0, u64::MAX / 2)?.unwrap_or(1).max(1);
            let wait = Duration::from_secs(a.number("wait_secs", 0, 25)?.unwrap_or(0));
            let look = run::read(id, after, wait, &|| caller.host.cancelled())?;
            page_answer(serde_json::to_value(&look).map_err(|error| failed(format!("The run cannot be shown: {error}")))?)
        }
        _ => {
            let op = caller
                .surface
                .find(&name)
                .ok_or_else(|| Stop::Failed(ops::unknown(&word(&name, 60))))?;
            if op.changes {
                return Err(refused(format!(
                    "`{}` changes something, and `page_read` only reads. Use `page_change`.",
                    op.name
                )));
            }
            page_answer(ops::read(op, &inner, &context(caller))?)
        }
    }
}

fn page_change(arguments: &Value, caller: &Caller) -> Out {
    let (name, inner) = page_args(arguments, "page_change")?;
    let op = caller
        .surface
        .find(&name)
        .ok_or_else(|| Stop::Failed(ops::unknown(&word(&name, 60))))?;
    if !op.changes || !op.name.starts_with("recipe.") {
        return Err(refused(format!(
            "A page may not carry out `{}`.",
            word(op.name, 60)
        )));
    }
    let plan = plan_op(caller, op, &inner)?;
    if let Some(nothing) = &plan.nothing {
        return Ok(Reply {
            text: nothing.clone(),
            structured: json!({"nothing": nothing}),
        });
    }
    let started = go(caller, "page_change", &plan, None)?;
    match started.run {
        Some(run) => Ok(Reply {
            text: format!("Started run {run}."),
            structured: json!({"run": run}),
        }),
        None => Ok(Reply {
            text: "Done.".to_string(),
            structured: started.answer.unwrap_or_else(|| json!({})),
        }),
    }
}
