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
#[cfg(not(feature = "system"))]
use crate::ops::container;
use crate::ops::{self, Context, Op};
use crate::run;
use crate::wire::{By, Failure, FailureKind, ListedRun, OutputLine, RunEnd, RunRecord};
use crate::Surface;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::LazyLock;
use std::time::Duration;

#[cfg(feature = "system")]
mod change;
#[cfg(feature = "system")]
mod firewall;
#[cfg(feature = "system")]
mod firewalld;
#[cfg(feature = "system")]
mod kde;
#[cfg(feature = "system")]
mod login_page;
#[cfg(feature = "system")]
mod rules;
#[cfg(feature = "system")]
mod spare;
#[cfg(feature = "system")]
mod system;
#[cfg(feature = "system")]
pub(crate) use system::{newer_release, rfc3339};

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

/// An inline image content block returned alongside a tool's text (never placed
/// in `structuredContent` or `text`).
#[derive(Debug, Clone)]
pub struct ImageBlock {
    pub mime_type: String,
    pub data_base64: String,
}

/// A tool's answer: the same facts twice, in words and as JSON, plus optional
/// inline image blocks (e.g. rendered login page previews).
#[derive(Debug, Clone)]
pub struct Reply {
    /// The one text block, at most 12 KB.
    pub text: String,
    pub structured: Value,
    pub images: Vec<ImageBlock>,
}

type Out = Result<Reply, Stop>;

/// How the line begins that tells an agent that nobody needs to ask for the
/// run: its host was given a task (`tasks.rs`).
pub(crate) const FOLLOWED: &str = "Your chat program follows this run by itself";

/// The longest answer in words.
const TEXT_MAX: usize = 12_000;
/// What a run's lines may take of an answer.
const LINES_MAX: usize = 6_000;
/// What one line of a run may take of it.
const LINE_SHOWN: usize = 400;
/// How long a question may be, with a margin under the 2 KB `ask.rs` allows.
const QUESTION_MAX: usize = 1_900;
/// How many recipes `find_recipes` gives at a time.
const PAGE: usize = 20;

/// The words of the container's program, or of a full system's.
const fn sys(container: &'static str, system: &'static str) -> &'static str {
    if cfg!(feature = "system") {
        system
    } else {
        container
    }
}

/// Where a question says a change goes: the container, or the account on a
/// full system.
fn at() -> String {
    if cfg!(feature = "system") {
        format!("for this account on {}", mcp::system())
    } else {
        format!("in the container {}", mcp::system())
    }
}

/// Where a question says a program is taken from.
fn off() -> String {
    if cfg!(feature = "system") {
        format!("from this account on {}", mcp::system())
    } else {
        format!("from the container {}", mcp::system())
    }
}

/// The field that names the system in what `show` answers.
const NAME_KEY: &str = "system";

/// The pages `show` opens.
#[cfg(not(feature = "system"))]
const SHOWN: &[&str] = &["overview", "browse", "program", "installed", "run", "storage", "sources", "files", "processes", "image"];
#[cfg(feature = "system")]
const SHOWN: &[&str] = &["overview", "browse", "program", "installed", "run", "storage", "sources"];

/// What `for` says on the tools that change software.
const WHOSE: &str = "`me` (the default): this account's own software, which the person is asked about. `everyone`: the system's own, under the grant: into the spare root with two roots, into the running system with one. One program per call for install and remove.";

/// What a tool takes: on a full system `for` as well, where the tool is about
/// whose software it is.
fn takes<'a>(own: &[&'a str]) -> Vec<&'a str> {
    let mut all = own.to_vec();
    if cfg!(feature = "system") {
        all.push("for");
    }
    all
}

/// `for`: whose software a tool is about. Only a full system has any for everyone.
fn with_for(mut properties: Value, words: &str) -> Value {
    if cfg!(feature = "system") {
        properties["for"] = json!({"type": "string", "enum": ["me", "everyone"], "description": words});
    }
    properties
}

// ------------------------------------------------------------------- the list

/// Every tool, in the order the host is told, with the words of this system.
pub static TOOLS: LazyLock<Vec<Tool>> = LazyLock::new(|| {
    WRITTEN
        .iter()
        .map(|tool| Tool {
            description: described(tool.description),
            ..*tool
        })
        .collect()
});

/// A description as this system has it: its commands, and on OpenRC the names
/// of its services and of its log's numbers.
fn described(written: &'static str) -> &'static str {
    #[allow(unused_mut)]
    let mut text = crate::skills::here(written);
    #[cfg(feature = "system")]
    if crate::host::init() == crate::host::Init::Openrc {
        text = text
            .replace("(a unit, as `sshd.service`)", "(its name, as `sshd`)")
            .replace("as journalctl numbers them", "as syslog numbers them");
    }
    if text == written {
        written
    } else {
        // Once for each tool, for as long as the program runs.
        text.leak()
    }
}

/// Whether OpenRC keeps this system's services.
#[cfg(feature = "system")]
fn openrc() -> bool {
    crate::host::init() == crate::host::Init::Openrc
}

/// The tools as they are written here.
const WRITTEN: &[Tool] = &[
    Tool {
        name: "show",
        title: "Show a page",
        description: sys(
            "Opens a page for the person, beside the chat or in it: overview, browse, program (needs `name`), installed, run (needs `run`), storage, sources, files (`path` optional), processes or image. The answer also says in words what the page shows, so you do not need the page.",
            "Opens a page for the person, beside the chat or in it: overview, browse, program (needs `name`), installed, run (needs `run`), storage or sources. The answer also says in words what the page shows, so you do not need the page. The pages show the account's own software; `system` has the rest.",
        ),
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: true,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || {
            let mut properties = json!({
                "page": {"type": "string", "enum": SHOWN, "description": "Which page."},
                "name": text_schema("The program, for the page `program`."),
                "run": text_schema("The run, for the page `run`.")
            });
            if !cfg!(feature = "system") {
                properties["path"] = text_schema("The folder or file, for the page `files`.");
            }
            obj(properties, &["page"])
        },
        output: || out(json!({"page": {"type": "string"}, NAME_KEY: {"type": "string"}, "summary": {"type": "string"}}), &["page", NAME_KEY, "summary"]),
        run: show,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "system",
        title: "About this system",
        description: "The first call on this computer. Facts about it in one answer: first what needs attention (failed services, an update that is ready, a root that fell back or waits for the next start, a nearly full disk, a restart that is due), then the roots, the release, the boot loader and Secure Boot, the services, the disks and the network in short. Its first lines say what you may change here and until when. `part` gives one of them in full. It asks nobody and reaches no network.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({"part": {"type": "string", "enum": ["roots", "release", "boot", "services", "disks", "network"], "description": "Only this part, in full."}}), &[]),
        output: || out(json!({
            "level": {"type": "string"}, "until": {"type": ["integer", "null"]}, "free_sudo": {"type": "boolean"},
            "attention": {"type": "array", "items": {"type": "string"}}
        }), &["level", "attention"]),
        run: system::system,
    },
    #[cfg(not(feature = "system"))]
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
        description: sys(
            "Searches the recipes in the sources added so far that can be installed in this container, 20 at a time, by words and category. Without words it lists all of those in order. `all` also lists those that cannot, with the reason. If a program has no recipe, write one (skill `write-a-recipe`). Continue with `after` set to the last name you got.",
            "Searches the recipes in the sources added so far that can be installed here, 20 at a time, by words and category. Without words it lists all of those in order. `all` also lists those that cannot, with the reason. `for` `everyone` searches the system's own recipes, the ones `install` with `for` `everyone` takes. If a program has no recipe, write one (skill `write-a-recipe`). Continue with `after` set to the last name you got.",
        ),
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                with_for(
                    json!({
                        "words": text_schema("Words to look for in the name, the description and the commands. Every word must be there."),
                        "category": text_schema("Only this category."),
                        "all": {"type": "boolean", "description": "Also the recipes that cannot be installed here, with the reason."},
                        "after": text_schema("Continue after this recipe name.")
                    }),
                    "`me` (the default): the recipes for this account. `everyone`: the system's own.",
                ),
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
        description: "One recipe: what it does, the commands it adds, what its installation may use (hosts, download size, memory, time), what it keeps, and what is new compared with the installed version. `text` adds the recipe's own text. If a program has no recipe, write one instead (skill `write-a-recipe`).",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                with_for(
                    json!({
                        "name": text_schema("The recipe's name."),
                        "source": text_schema("The source it comes from, when two sources have the name."),
                        "text": {"type": "boolean", "description": "Also give the recipe's text."}
                    }),
                    "`me` (the default): the recipe for this account. `everyone`: the system's own.",
                ),
                &["name"],
            )
        },
        output: || out(json!({
            "name": {"type": "string"}, "version": {"type": "string"}, "source": {"type": "string"}, "sha256": {"type": "string"},
            "programs": {"type": "array", "items": {"type": "string"}},
            "why_not": {"type": "string"},
            "uses": {"type": "object"}, "new_since_installed": {"type": "array"}
        }), &["name", "version", "uses"]),
        run: read_recipe,
    },
    Tool {
        name: "installed",
        title: "What is installed",
        description: sys(
            "The installed programs with their versions, which have an update, and what each update newly asks for. `upstream` also asks the programs' upstreams for newer versions, which takes longer and reaches the network.",
            "The installed programs with their versions, which have an update, and what each update newly asks for. `for` `everyone` lists the system's own software, in the running root. `upstream` also asks the programs' upstreams for newer versions, which takes longer and reaches the network; it is for your own software only.",
        ),
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: true,
        input: || obj(
            with_for(
                json!({"upstream": {"type": "boolean", "description": "Also ask upstream for newer versions."}}),
                "`me` (the default): the programs of this account. `everyone`: the system's own.",
            ),
            &[],
        ),
        output: || out(json!({"programs": {"type": "array", "items": {"type": "object"}}}), &["programs"]),
        run: installed,
    },
    Tool {
        name: "history",
        title: "What was done to the software",
        description: sys(
            "What was installed, updated and removed, newest first, at most 30 entries: when, what, the program, the version before and after, and where its recipe came from.",
            "What was installed, updated and removed, newest first, at most 30 entries: when, what, the program, the version before and after, and where its recipe came from. `for` `everyone` is the system's own changes, with the root each one went into, installs, updates and removals, and releases that were applied or finished after a cut-off.",
        ),
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(
            with_for(json!({}), "`me` (the default): the changes of this account's own software. `everyone`: those of the system's own."),
            &[],
        ),
        output: || out(json!({"entries": {"type": "array", "items": {"type": "object"}}}), &["entries"]),
        run: history,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "prepare_root",
        title: "Prepare the spare root",
        description: "Fills the spare root; the running system stays as it is, and nothing there is active until the computer starts into it. `copy` makes it an exact copy of the running root. When that erases something only the spare root has, the call changes nothing and lists it; with `yes` it copies without asking. `merge` copies too and keeps what the spare root has of its own (programs, files changed by hand). `update` merges and installs the newest release, or with `reinstall` the one it has. Where a merge or update finds that both roots changed the same thing differently, the call changes nothing and lists the clashes: ask the person which side to keep, then call again with `take_a` and `take_b`. `root_changes` with `plan` true shows the plan first. A spare root that is broken is reset with `copy` and `fresh`. It needs the level `prepare`, which the person gives with `sudo recmcp allow prepare`, and then asks nobody. `allow_no_unlock` changes nothing: the answer has the command for the person. On a computer with one root only `update` works: it installs the release into the running system, with the level `change` (`sudo recmcp allow change`), and the person is asked every time; the release's kernel becomes the default boot entry and takes effect at the next start, and there is no other root to go back to. It returns a run at once: follow it with `run_status`.",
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
                    "what": {"type": "string", "enum": ["copy", "merge", "update"], "description": "`copy`: exactly the running root. `merge`: the running root, with the spare root's own changes. `update`: a merge and the newest release."},
                    "yes": {"type": "boolean", "description": "With `copy`: erase what only the spare root has, without asking."},
                    "take_a": {"type": "array", "items": {"type": "string"}, "description": "The clashes where root A's side stays, as `root_changes` names them: `package:NAME`, `file:/PATH` or `root`."},
                    "take_b": {"type": "array", "items": {"type": "string"}, "description": "The same for root B's side."},
                    "fresh": {"type": "boolean", "description": "With `copy`: makes the spare root's filesystem anew, for a broken one, without looking at it or asking. With `update`: keeps nothing of the spare root. Not with `take_a` or `take_b`."},
                    "reinstall": {"type": "boolean", "description": "With `update`: install the release the system has again."},
                    "allow_no_unlock": {"type": "boolean", "description": "With `update`: accepting a release initramfs without the unlock step on an encrypted installation. Changes nothing: the answer says what would happen and the command for a person who replaces the initramfs before that root starts."}
                }),
                &["what"],
            )
        },
        output: || out(json!({"run": {"type": "string"}, "confirmed_by": {"type": "string"}}), &["run", "confirmed_by"]),
        run: system::prepare_root,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "root_changes",
        title: "Compare the two roots' changes",
        description: "What each root has that the other lacks since the last copy: programs installed, updated or removed, a release, and files changed by hand. `relation` is `same`, `ahead` (only the spare root has changes), `behind` (only the running one), `both` or `unknown`. With `plan` true it also says what `prepare_root` with `what` `merge` would do and what clashes. It reads both roots and changes neither. `unfinished` names a copy or program change into the spare root that was cut off, and `by_hand_checked` false means the roots could not be compared, so an empty list does not mean there are no changes. It needs the level `prepare` (`sudo recmcp allow prepare`) and a computer with two roots.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({"plan": {"type": "boolean", "description": "Also what a copy would do, with its clashes. Default false."}}), &[]),
        output: || out(json!({"relation": {"type": "string"}, "changes": {"type": "array", "items": {"type": "object"}}, "plan": {"type": ["object", "null"]}, "by_hand_checked": {"type": "boolean"}, "unfinished": {"type": ["string", "null"]}}), &["relation", "changes", "plan", "by_hand_checked", "unfinished"]),
        run: system::root_changes,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "recover",
        title: "Finish a cut-off change",
        description: "Finishes or undoes a system change that was cut off in the middle by a power cut or a crash (`system` lists it as needing attention): Recipe puts the files right and runs what the change still lacks. With two roots it works in the spare root, needs the level `prepare` and asks nobody; with one root it works in the running system, needs the level `change` and the person is asked. It returns a run: follow it with `run_status`. When a path holds neither the old nor the new version, Recipe changes nothing more and the run says so. What then is the person's choice: `sudo recipe --system recover --abandon` keeps the root as it is, and nothing here does that.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || obj(json!({}), &[]),
        output: || out(json!({"run": {"type": ["string", "null"]}, "confirmed_by": {"type": "string"}}), &["run", "confirmed_by"]),
        run: system::recover,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "logs",
        title: "Read the logs",
        description: "Reads the system log. With no arguments, returns `summary`: each kind of message once with count, first/last time, whether it is still going on, and an `id` (pass it back as `kind` with `view` `lines`). `view` chooses: `summary`, `new` (what is new compared with `than`: `previous`, a time such as `-1h`, or a run id; says when the log does not go back far enough), `lines` (lines with marks, `before`/`after` paging, `kind` filter, and full verified metadata + command line when `at` names one mark), `around` (all senders from importance 6 up around a mark or time `at`, default 30 seconds each side), or `kept` (oldest line, size/limit, lines per day, top 10 senders, settings). Giving `service`, `time`, `importance`, `text`, `before`, `after` or `kind` without `view` returns `lines`. `time` takes `boot`, `previous`, `start:-N`, `-1h`, `yesterday` or a date/time. All log text and command lines stay inside marked blocks as untrusted data.",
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
                    "view": {"type": "string", "enum": ["summary", "new", "lines", "around", "kept"], "description": "Which answer to return. Default: `summary` when called with no arguments, or `lines` when filtering arguments are given."},
                    "service": text_schema(if openrc() { "Only this service." } else { "Only this unit." }),
                    "time": text_schema(if openrc() {
                        "Since when: `boot`, or a time such as `-1h`, `yesterday` or `2026-12-15 10:00`."
                    } else {
                        "Since when: `boot`, `previous`, `start:-N`, or a time as journalctl takes it, such as `-1h`, `yesterday` or `2026-12-15 10:00`."
                    }),
                    "importance": {"type": "integer", "minimum": 0, "maximum": 7, "description": "Only lines at this number and more urgent (3 error, 4 warning). Summary and `new` default to 4."},
                    "text": text_schema("Only lines that contain this text."),
                    "kind": text_schema("Only lines of this 8-character message kind `id` from `summary` or `new` (for `view` `lines`)."),
                    "before": text_schema("Cursor mark: older lines before it (for `view` `lines`)."),
                    "after": text_schema("Cursor mark: newer lines after it (for `view` `lines`)."),
                    "than": text_schema("For `view` `new`: `previous` (default), `start:-N`, a time such as `-1h` or `2026-12-29 10:00`, or a run id from `run_status`."),
                    "at": text_schema("For `view` `around`: a line mark or time. For `view` `lines`: one line mark to inspect all verified journald metadata and command line."),
                    "seconds": {"type": "integer", "minimum": 1, "maximum": 600, "description": "For `view` `around`: seconds before and after `at` (default 30)."}
                }),
                &[],
            )
        },
        output: || out(json!({"view": {"type": "string"}, "lines": {"type": "integer"}, "partial": {"type": "boolean"}, "incomplete": {"type": "boolean"}, "comparable": {"type": "boolean"}}), &[]),
        run: system::logs,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "logs_change",
        title: "Manage the system log",
        description: "Manages journald retention, per-service rate limits, and archived log cleanup. Never asks the person; works at the level `prepare` on two roots (`sudo recmcp allow prepare`) or `change` on one root (`sudo recmcp allow change`). Actions: `keep` (set `size` such as `500M`, `2G` or `default`, `days`, or both in /etc/systemd/journald.conf.d/60-recmcp.conf), `limit` (set `lines` per 30s for `service` in /etc/systemd/system/UNIT.d/60-recmcp-log.conf), `unlimit` (remove that file for `service`), `clean_up` (vacuum archived files down to `size`/`days`; always keeps the active file). `why` is required and recorded as a comment and in the log. `preview` true reports what would change without modifying anything and needs no grant. Cannot delete single lines or empty the log.",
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
                    "action": {"type": "string", "enum": ["keep", "limit", "unlimit", "clean_up"], "description": "What to change."},
                    "size": text_schema("For `keep` or `clean_up`: size such as `500M`, `2G`, `1024K` (1M to 100G). `keep` also accepts `default` to remove recmcp's override."),
                    "days": {"type": "integer", "minimum": 1, "maximum": 3650, "description": "For `keep` or `clean_up`: maximum days to keep."},
                    "service": text_schema("For `limit` or `unlimit`: service unit name such as `nginx.service`."),
                    "lines": {"type": "integer", "minimum": 10, "maximum": 100000, "description": "For `limit`: max log lines per 30 seconds for `service` (10 to 100000; 0 is rejected because it disables limiting)."},
                    "why": text_schema("Required one-line reason written as a comment in the drop-in file and recorded in the log."),
                    "preview": {"type": "boolean", "description": "true: only say what would change, without changing anything or needing a grant."}
                }),
                &["action", "why"],
            )
        },
        output: || out(json!({"changed": {"type": "boolean"}, "preview": {"type": "boolean"}, "action": {"type": "string"}}), &["changed", "preview"]),
        run: system::logs_change,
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
            "step": {"type": "string"}, "progress": {"type": "object"}, "next": {"type": "integer"},
            "result": {"type": "object"}, "runs": {"type": "array"}
        }), &[]),
        run: run_status,
    },
    #[cfg(not(feature = "system"))]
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
    #[cfg(not(feature = "system"))]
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
        output: || out(json!({"build_command": {"type": "string"}, "unproven": {"type": "array", "items": {"type": "string"}}}), &["build_command", "unproven"]),
        run: containerfile,
    },
    Tool {
        name: "install",
        title: "Install programs",
        description: sys(
            "Installs one to ten programs, with what they need. The person is asked first, once, with all the programs. It returns a run at once: follow it with `run_status`.",
            "Installs software on this computer, with Recipe: one to ten programs for this account, with what they need. The person is asked first, once, with all the programs. With `for` `everyone` it installs one program for the whole system, from the system's own recipes. On a computer with two roots that goes into the spare root: it needs the level `prepare` (`sudo recmcp allow prepare`), asks nobody, and is active after `start_root` and a restart. With one root it goes into the running system: it needs the level `change` (`sudo recmcp allow change`), and the person is asked. It returns a run at once: follow it with `run_status`.",
        ),
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: true,
        read_only: false,
        destructive: false,
        idempotent: true,
        open_world: true,
        input: || obj(with_for(json!({"names": names_schema("The recipes to install.", 10)}), WHOSE), &["names"]),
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
        description: sys(
            "Updates the named programs, or, without names, every program whose update asks for nothing new. Updates that ask for more are left out and named, so that you can ask for them by name. The person is asked first.",
            "Updates the named programs, or, without names, every program whose update asks for nothing new. Updates that ask for more are left out and named, so that you can ask for them by name. The person is asked first. With `for` `everyone` it updates the system's own programs, every one that has an update when no names are given: in the spare root, where nobody is asked and it is active after a start into that root, or with one root in the running system, where the person is asked. A new release of the whole system comes with `prepare_root`.",
        ),
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: true,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: true,
        input: || obj(with_for(json!({"names": names_schema("The programs to update.", 10)}), WHOSE), &[]),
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
        description: sys(
            "Removes installed programs. The person is asked first. `keep_files` keeps the downloads and build material of the programs too.",
            "Removes installed programs of this account. The person is asked first. `keep_files` keeps the downloads and build material of the programs too. With `for` `everyone` it removes one of the system's own programs, without `keep_files`: from the spare root, where nobody is asked and it is active after a start into that root, or with one root from the running system, where the person is asked.",
        ),
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: true,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                with_for(
                    json!({
                        "names": names_schema("The programs to remove.", 10),
                        "keep_files": {"type": "boolean", "description": "Keep their downloads and build material."}
                    }),
                    WHOSE,
                ),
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
    #[cfg(feature = "system")]
    Tool {
        name: "start_root",
        title: "Choose the root that starts",
        description: "Chooses what the computer starts into, with recab. `next`: the spare root at the next start, once; when that start goes badly, the one after it goes back by itself. `cancel`: takes that back. `keep`: the running root becomes the one that every start goes into. `next` refuses a spare root that lacks changes of the running system; `older` true starts it all the same, for a person who wants the older system. The person is asked first. Nothing restarts: `restart` does. It needs the level `change` (`sudo recmcp allow change`), and a computer with two roots.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "what": {"type": "string", "enum": ["next", "cancel", "keep"], "description": "`next`: start the spare root once. `cancel`: take that back. `keep`: make the running root the default."},
            "older": {"type": "boolean", "description": "With `next`: start the spare root although it lacks changes of the running system. Default false."}
        }), &["what"]),
        output: changed,
        run: change::start_root,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "undo_settings",
        title: "Set a setting back",
        description: "Sets one file in /etc back to what the system ships, at the next start, with recab. The changed file is moved aside, not deleted. The person is asked first. It needs the level `change` (`sudo recmcp allow change`), and a computer with two roots. It covers how the system looks and sounds, its language, keyboard and time, such as /etc/chrony.conf (on AcornOS /etc/chrony/chrony.conf) or /etc/locale.conf. Every other file stays with the person, because it can decide who gets in or what root runs: `sudo recab settings reset /etc/FILE`. So does bringing back the whole /etc from before an update: `sudo recab status` names the saved ones, and `sudo recab settings restore NAME` brings one back.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || obj(json!({"path": text_schema("The whole path of the file, as /etc/hostname.")}), &["path"]),
        output: changed,
        run: change::undo_settings,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "service",
        title: "Start or stop a service",
        description: "Starts, stops or restarts a service of this system now, or lets it start with the computer (`enable`) or not (`disable`). `system` with `part` `services` lists them. The person is asked first. It needs the level `change` (`sudo recmcp allow change`). Services that hold the system together, guard it or keep its log stay with the person, and the answer names the command for them. With two roots the settings in /etc are saved before the first such change; `sudo recab settings restore NAME` brings them back (`sudo recab status` lists the names).",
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
                    "action": {"type": "string", "enum": ["start", "stop", "restart", "enable", "disable"]},
                    "name": text_schema("The service, as `sshd` or `sshd.service`.")
                }),
                &["action", "name"],
            )
        },
        output: changed,
        run: change::service,
    },
    // Offered in place of the three below where there is no recfirewall.
    #[cfg(feature = "system")]
    firewalld::TOOL,
    #[cfg(feature = "system")]
    Tool {
        name: "firewall_state",
        title: "What may reach this computer",
        description: "What can reach this computer over a network, and why: the firewall (recfirewall) in one answer. `open` has each opening with who it is for, what it is for and the program that listens (null: nothing uses it, so it may be closed). `listening_but_closed` has the programs that wait for connections which the firewall refuses, usually the answer to `I installed it and cannot reach it`. `refused_lately` has who was turned away in the last hour, and `other_rules` what Podman and other programs open past the firewall. `active` says whether the rules in force are those of its file (`matches`, `differs`, `missing`: everything is open, `unknown`: not looked at), and `next` what to do then. It changes nothing and asks nobody.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({}), &[]),
        output: firewall_state_out,
        run: firewall::firewall_state,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "firewall_change",
        title: "Open or close a port",
        description: "Opens a port in the firewall of this computer, or closes it, now and after a restart. `open` needs `from`, who may connect, and `why`, what it is for. `from` has no default: ask the person when you do not know who should reach it, and prefer the narrowest that works. `preview` true says what would change, with its warnings, and changes nothing and asks nobody. `close` takes `port` alone and closes that whole opening for everyone it is open to. Without `preview` the person is asked first, and it needs the level `change` (`sudo recmcp allow change`). With two roots the settings in /etc are saved before the first such change; `sudo recab settings restore NAME` brings them back (`sudo recab status` lists the names). `firewall_state` says what is open.",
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
                    "action": {"type": "string", "enum": ["open", "close"], "description": "`open` lets connections in, `close` stops letting them in."},
                    "port": text_schema("The port and its protocol, as `8096/tcp` or `53/udp`, or a range, `6000-6010/tcp`."),
                    "from": {
                        "anyOf": [
                            {"type": "string"},
                            {"type": "array", "items": {"type": "string"}, "minItems": 1}
                        ],
                        "description": "Who may connect; needed for `open`, and there is no default. `private`: devices with private addresses, which is the network the computer is in, at home and also in a café. `anywhere`: every network the computer is in, also the internet if it reaches the computer. `multicast`: udp only, discovery on the network such as mDNS. Or addresses, one or a list: [\"192.168.1.20\", \"10.8.0.0/24\", \"fd00::/64\"]. A name of a network is not taken."
                    },
                    "why": text_schema("Needed for `open`: one line that says what it is for, as `Jellyfin for the television`, so that whoever looks later knows whether it may be closed."),
                    "preview": {"type": "boolean", "description": "true: only say what would change."}
                }),
                &["action", "port"],
            )
        },
        output: firewall_change_out,
        run: firewall::firewall_change,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "firewall_check",
        title: "Why a device cannot connect",
        description: "Answers one question, `can a device connect to this port, and if not, what stops it?`, and stops at the first thing that does: nothing listens (`cause` `not_listening`), the program listens for this computer only so no firewall change will help (`this_computer_only`), no opening covers the port or this address (`no_opening`, with the `firewall_change` call that would in `next`), another program's rules (`other_rules`), or nothing on this computer (`nothing_here`: look at the network between). With `from` it also says whether that device was really refused in the last hour. It reads the rules and sends no packets, changes nothing and asks nobody.",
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
                    "port": text_schema("One port and its protocol, as `8096/tcp` or `53/udp`; no range."),
                    "from": text_schema("The address of the device that cannot connect, as `192.168.1.20`, if it is known. Not a word such as `private`, and no list.")
                }),
                &["port"],
            )
        },
        output: firewall_check_out,
        run: firewall::firewall_check,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "put_recipe",
        title: "Give the system a recipe",
        description: "Puts one recipe file you wrote into the system's own recipe folder, so that `install` with `for` `everyone` takes it as `local:NAME`: no source to add, and no sudo. Recipe checks it first; the person is asked, with its digest and the hosts it may reach. A recipe of that name there is replaced. It needs the level `change` (`sudo recmcp allow change`).",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                json!({
                    "file": text_schema("The recipe file, as a whole path this account can read, such as /home/you/recipes/prog.rhai."),
                    "name": text_schema("Its name there. Without it: the file's name without `.rhai`.")
                }),
                &["file"],
            )
        },
        output: changed,
        run: change::put_recipe,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "restart",
        title: "Restart the computer",
        description: "Restarts this computer, a few seconds after the answer. The person is asked first, and told who is signed in, what is cut off and which root starts. It is refused while a change of the system is under way. It needs the level `change` (`sudo recmcp allow change`).",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: false,
        open_world: false,
        input: || obj(json!({}), &[]),
        output: changed,
        run: change::restart,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "tell_person",
        title: "Send the person a message",
        description: "Sends the person a short message on their phone, for when they are not at the chat: what broke, what you did about it, or what you need from them. It works once the person set it up (`sudo recmcp messages ntfy`), and asks nobody. The computer's name is added. Plain words, no logs, no secrets and nothing private: it passes through a server that others run. It brings no answer back, so it is no way to ask for a yes. Do not send what you already say in the chat to a person who is there.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: false,
        idempotent: false,
        open_world: true,
        input: || {
            obj(
                json!({
                    "message": {"type": "string", "maxLength": crate::messages::LONGEST, "description": "What the person should know, in a few sentences."},
                    "urgent": {"type": "boolean", "description": "It cannot wait: the phone may sound through its quiet hours. Default false."}
                }),
                &["message"],
            )
        },
        output: || out(json!({"sent": {"type": "boolean"}}), &["sent"]),
        run: tell_person,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "rules",
        title: "Start an agent when something happens",
        description: "The rules of recagent: when a service fails, a disk fills, a release appears or a root falls back, start an agent program with your instructions, also with nobody signed in and no chat open. `what`: `add` (a `name` that exists is replaced), `show` (all, or one `name`), `try` (start it now), `remove`, `off` and `on` (all rules). A rule `may` `look` (changes nothing, the default) or `fix` (its agent is root). Without limits: 20 minutes a run, 10 between starts, 3 starts in 24 hours. recagent keeps the rules and decides what is allowed. `add`, `try` and `on` need root through sudo without a password, as in an AI started with `recagent run`; where that fails the answer is the command for a terminal.",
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
                    "what": {"type": "string", "enum": ["add", "show", "try", "remove", "off", "on"]},
                    "name": text_schema("The rule's name: up to 40 letters, digits, `-` and `_`. For `add`, `try`, `remove`; with `show`, only that rule."),
                    "event": {"type": "string", "enum": rules::EVENTS, "description": "For `add`: what wakes the rule."},
                    "service": text_schema("With `service_failed`: only this service, such as `nginx`."),
                    "mount": text_schema("With `disk_nearly_full`: only the disk mounted here, such as `/home`."),
                    "agent": {"type": "string", "enum": rules::AGENTS, "description": "The agent program to start. This or `command`. recagent refuses `opencode` with `look`."},
                    "command": {"type": "array", "minItems": 1, "items": {"type": "string"}, "description": "Another program and its arguments, which reads the instructions on standard input. This or `agent`."},
                    "instructions": text_schema("For `add`: the task, in the words of the person or yours, at most 16 KiB. The agent has nothing of this conversation: say what to read first and what to do."),
                    "may": {"type": "string", "enum": ["look", "fix"], "description": "Default `look`."},
                    "longest_minutes": {"type": "integer", "minimum": 1, "maximum": rules::LONGEST_MINUTES, "description": "The longest run."},
                    "pause_minutes": {"type": "integer", "minimum": 1, "maximum": rules::PAUSE_MINUTES, "description": "The shortest time between two starts."},
                    "per_day": {"type": "integer", "minimum": 1, "maximum": rules::PER_DAY, "description": "The most starts in 24 hours."}
                }),
                &["what"],
            )
        },
        output: || out(json!({
            "what": {"type": "string"},
            "on": {"type": "boolean"},
            "stopped": {"type": "boolean"},
            "rules": {"type": "array", "items": {"type": "object"}}
        }), &["what"]),
        run: rules::rules,
    },
    Tool {
        name: "change_sources",
        title: "Change where recipes come from",
        description: sys(
            "`add` a source (an `address` or a `folder`), `remove` one (`name`), or `refresh` the lists (all, or one `name`). Adding and removing ask the person. Recipes from a folder you wrote are installed like any other, and the question says they are from that folder.",
            "`add` a source (an `address` or a `folder`), `remove` one (`name`), or `refresh` the lists (all, or one `name`). `refresh` with `name` `system` looks in the signed list for newer versions of the system's programs (`sudo recipe refresh system`); it is always for everyone, and then `update` with `for` `everyone` installs them. Adding and removing ask the person. Recipes from a folder you wrote are installed like any other, and the question says they are from that folder. With `for` `everyone` it is the system's own sources, which `install` with `for` `everyone` takes recipes from and runs as root: it needs the level `change` (`sudo recmcp allow change`) and the person is asked every time, also for `refresh`. An address for everyone must start with `https://`, and a folder for everyone must be root's alone with everything in it, so a folder of yours is copied by the person into one that is (the refusal names the command); for one recipe `put_recipe` is the way.",
        ),
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: true,
        input: || {
            obj(
                with_for(
                    json!({
                        "action": {"type": "string", "enum": ["add", "remove", "refresh"]},
                        "address": text_schema("For `add`: a repository on github.com or gitlab.com, or the address its files are fetched from."),
                        "branch": text_schema("For `add` with an `address`: the branch its list of recipes is on. Without it: main."),
                        "folder": text_schema("For `add`: a folder of recipes on this computer, as an absolute path."),
                        "name": text_schema("For `remove`: the source. For `refresh`: only this source.")
                    }),
                    "`me` (the default): this account's own sources. `everyone`: the system's own sources, under the grant of level `change`.",
                ),
                &["action"],
            )
        },
        output: || out(json!({"run": {"type": "string"}}), &["run"]),
        run: change_sources,
    },
    Tool {
        name: "clean_up",
        title: "Clean up",
        description: sys(
            "Deletes downloads, build leftovers or old logs. Recipe fetches or makes the first two again when they are needed. `name` limits it to one program, and then the person is asked, because the cleanup of the recipe itself runs too.",
            "Deletes downloads, build leftovers or old logs. Recipe fetches or makes the first two again when they are needed. `name` limits it to one program, and then the person is asked, because the cleanup of the recipe itself runs too. With `for` `everyone` it cleans what the system's own changes left (downloads, build material, logs), under the grant, and asks nobody; it takes no `name`, because the recipe's own cleanup would run as root.",
        ),
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || {
            obj(
                with_for(
                    json!({
                        "what": {"type": "string", "enum": ["downloads", "build", "logs"]},
                        "name": text_schema("Only this program. Not with `for` `everyone`.")
                    }),
                    "`me` (the default): what this account's own software left. `everyone`: what the system's own changes left.",
                ),
                &["what"],
            )
        },
        output: || out(json!({"run": {"type": "string"}}), &["run"]),
        run: clean_up,
    },
    #[cfg(not(feature = "system"))]
    Tool {
        name: "run_command",
        title: "Run a command",
        description: "Runs a command line (`sh -c`) as the container's ordinary account, in `folder` (/work if it exists, else the home). The person sees the whole command and its `input`, and is asked for every one, or once for all commands for one hour: then you get a `pass`, which you send with your next commands and files. Waits up to `wait_secs` (default 20) and then goes on as a run.",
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
            "next": {"type": "integer"}, "pass": {"type": "string"}
        }), &["run", "state"]),
        run: run_command,
    },
    #[cfg(not(feature = "system"))]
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
        description: sys("Stops a run. Always allowed.", "Stops a run. One that changes the whole system (`for` `everyone`, `prepare_root`) needs the level it was started with, and goes on to its end without it."),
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
    #[cfg(feature = "system")]
    Tool {
        name: "login_page_guide",
        title: "Read login Agent Page guide",
        description: "Reads the complete reclogin Agent Page Standard 0.1 guide: allowed HTML/CSS/SVG, granular protected login slots, CSS custom property hooks, limits, and local images. Call this before designing a login page.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "target": {"type": "string", "enum": ["me", "system"], "description": "Which login page (`me` or `system`)."}
        }), &[]),
        output: || out(json!({"status": {"type": "string"}, "standard": {"type": "string"}, "guide": {"type": "string"}}), &["status"]),
        run: login_page::login_page_guide,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "login_page_get",
        title: "Read login Agent Page",
        description: "Reads the live login Agent Page HTML/CSS (or the shipped default page with `source: \"default\"` and `live: false` when no override is published), version history (`what`: `versions`), available local images (`what`: `images`), editable pages (`what`: `pages`), or a saved preview (`preview_id`).",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "target": {"type": "string", "enum": ["me", "system"], "description": "Which login page (`me` or `system`)."},
            "what": {"type": "string", "enum": ["page", "versions", "images", "pages"], "description": "What to read."},
            "preview_id": text_schema("Read a specific saved preview."),
            "version_id": text_schema("Read a specific earlier version.")
        }), &[]),
        output: || out(json!({"status": {"type": "string"}}), &["status"]),
        run: login_page::login_page_get,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "login_page_preview",
        title: "Preview login Agent Page",
        description: "Validates HTML and CSS (or atomic `edits` against the live or shipped default page, or an earlier `version_id`) against Agent Page Standard 0.1 including multi-state drawn-page protected-slot checks, saves a private 24h preview, and returns an inline PNG preview image for the chosen `state`. Never changes the live login screen.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: false,
        idempotent: false,
        open_world: false,
        input: || obj(json!({
            "target": {"type": "string", "enum": ["me", "system"], "description": "Which login page (`me` or `system`)."},
            "html": text_schema("Full Agent Page HTML fragment."),
            "css": text_schema("Full Agent Page CSS."),
            "edits": {"type": "array", "description": "Atomic edits applied against the live page, or the shipped default page if none is published: [{file: 'html'|'css', old, new, all?}]."},
            "version_id": text_schema("Preview an earlier version from history."),
            "disclosure": {"type": "string", "enum": ["human-only", "ai-assisted", "ai-autonomous"], "description": "Who wrote the visible words (Standard 7.2)."},
            "state": {
                "type": "string",
                "enum": [
                    "login",
                    "wrong-password",
                    "return",
                    "guest",
                    "guest-running",
                    "other",
                    "no-users",
                    "expired-password",
                    "shutdown",
                    "keyboard",
                    "session-menu",
                    "caps-lock",
                    "second-screen",
                    "auto",
                    "checking",
                    "starting",
                    "cancelling",
                    "returning",
                    "ending-guest",
                    "restarting",
                    "shutting-down"
                ],
                "description": "Which user-noticeable login screen state to preview (default `login`)."
            },
            "size": text_schema("Preview dimensions as WxH (default 1280x800).")
        }), &[]),
        output: || out(json!({
            "status": {"type": "string"},
            "preview_id": {"type": "string"},
            "target": {"type": "string"},
            "html_errors": {"type": "array"},
            "css_errors": {"type": "array"},
            "warnings": {"type": "array"}
        }), &["status"]),
        run: login_page::login_page_preview,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "login_page_publish",
        title: "Publish login Agent Page",
        description: "Re-validates and atomically publishes an exact `preview_id` to the live login screen (`me` or `system`). Asks the person first and snapshots the previous live page for rollback.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: false,
        idempotent: false,
        open_world: false,
        input: || obj(json!({
            "target": {"type": "string", "enum": ["me", "system"], "description": "Which login page (`me` or `system`)."},
            "preview_id": text_schema("Exact preview_id returned by login_page_preview.")
        }), &["preview_id"]),
        output: || out(json!({"status": {"type": "string"}, "target": {"type": "string"}, "version_id": {"type": "string"}}), &["status"]),
        run: login_page::login_page_publish,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "login_page_remove",
        title: "Remove login Agent Page",
        description: "Archives and removes the live login Agent Page for `me` or `system`, restoring the built-in login screen. Asks the person first.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "target": {"type": "string", "enum": ["me", "system"], "description": "Which login page (`me` or `system`)."},
            "confirm": {"type": "boolean", "description": "Must be true."}
        }), &["confirm"]),
        output: || out(json!({"status": {"type": "string"}, "target": {"type": "string"}, "removed": {"type": "boolean"}}), &["status"]),
        run: login_page::login_page_remove,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "kde_look",
        title: "Inspect KDE Plasma look-and-feel",
        description: "Reads active KDE Plasma 6 look-and-feel settings and lists installed options (`what`: `overview`, `global_themes`, `color_schemes`, `desktop_themes`, `cursor_themes`, `icon_themes`, `wallpapers`, `fonts`, or `panel`). Read-only and user-scoped.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "what": {"type": "string", "enum": ["overview", "global_themes", "color_schemes", "desktop_themes", "cursor_themes", "icon_themes", "wallpapers", "fonts", "panel"], "description": "Which look-and-feel area to inspect (default `overview`)."}
        }), &[]),
        output: || out(json!({"what": {"type": "string"}}), &["what"]),
        run: kde::kde_look,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "kde_look_set",
        title: "Change KDE Plasma look-and-feel",
        description: "Applies user-scoped KDE Plasma 6 look-and-feel changes using installed Plasma tools: global theme (with optional `reset_layout`), color scheme, accent color, Plasma desktop style, cursor theme/size, icon theme, widget style, wallpaper (with optional `wallpaper_fill_mode`), fonts, and primary panel settings. No root needed; asks the person first.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "global_theme": text_schema("Global Theme package id from `kde_look` with `what` `global_themes`."),
            "reset_layout": {"type": "boolean", "description": "With `global_theme`: reset panel and desktop widget layout to the theme default."},
            "color_scheme": text_schema("Color scheme name from `kde_look` with `what` `color_schemes`."),
            "accent_color": text_schema("Hex color (`#RRGGBB`) or SVG color name."),
            "desktop_theme": text_schema("Plasma style name from `kde_look` with `what` `desktop_themes`."),
            "cursor_theme": text_schema("Cursor theme id from `kde_look` with `what` `cursor_themes`."),
            "cursor_size": {"type": "integer", "minimum": 12, "maximum": 128, "description": "Cursor size in pixels."},
            "icon_theme": text_schema("Installed icon theme id from `kde_look` with `what` `icon_themes`."),
            "widget_style": text_schema("Qt widget style name (e.g. `Breeze`)."),
            "wallpaper": text_schema("Absolute path to an image file or installed wallpaper package directory."),
            "wallpaper_fill_mode": {"type": "string", "enum": crate::ops::kde::WALLPAPER_FILL_MODES, "description": "With `wallpaper`: how to scale the image."},
            "fonts": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "general": text_schema("UI font (Qt font string)."),
                    "fixed": text_schema("Monospace font (Qt font string)."),
                    "smallest_readable": text_schema("Small font (Qt font string)."),
                    "toolbar": text_schema("Toolbar font (Qt font string)."),
                    "menu": text_schema("Menu font (Qt font string)."),
                    "window_title": text_schema("Window titlebar font (Qt font string).")
                }
            },
            "panel": {
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "location": {"type": "string", "enum": crate::ops::kde::PANEL_LOCATIONS},
                    "alignment": {"type": "string", "enum": crate::ops::kde::PANEL_ALIGNMENTS},
                    "visibility": {"type": "string", "enum": crate::ops::kde::PANEL_HIDING},
                    "floating": {"type": "boolean"},
                    "height": {"type": "integer", "minimum": 20, "maximum": 120}
                }
            }
        }), &[]),
        output: || out(json!({"applied": {"type": "array"}, "live_reload": {"type": "array"}, "confirmed_by": {"type": "string"}}), &["applied"]),
        run: kde::kde_look_set,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "kde_color_scheme_save",
        title: "Save a KDE color scheme",
        description: "Creates or updates a user-scoped `.colors` scheme in `~/.local/share/color-schemes/` from a built-in OS preset (`acornos-dark`, `acornos-light`, `emberos-dark`, `emberos-light`, `levitateos-dark`, `levitateos-light`) or a custom `#RRGGBB` palette (auto-deriving omitted roles), and optionally applies it immediately with `plasma-apply-colorscheme`. No root needed; asks the person first.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "preset": {"type": "string", "enum": crate::ops::kde::COLOR_SCHEME_PRESETS, "description": "Built-in OS color palette preset."},
            "id": text_schema("Scheme id / filename stem (defaults to preset id, e.g. `AcornOSDark`)."),
            "name": text_schema("Human-readable display name (defaults to preset name or `id`)."),
            "palette": {
                "type": "object",
                "additionalProperties": false,
                "description": "Custom `#RRGGBB` colors (overrides `preset` when set; requires `surface`, `text`, and `accent` without `preset`).",
                "properties": {
                    "surface": text_schema("Window background (`#RRGGBB`)."),
                    "surface_raised": text_schema("View/button/tooltip background (`#RRGGBB`)."),
                    "surface_sunken": text_schema("Alternate row / sunken background (`#RRGGBB`)."),
                    "text": text_schema("Primary foreground text (`#RRGGBB`)."),
                    "text_muted": text_schema("Inactive / muted text (`#RRGGBB`)."),
                    "accent": text_schema("Selection, link, and focus color (`#RRGGBB`)."),
                    "highlight": text_schema("Visited link / secondary accent (`#RRGGBB`)."),
                    "band": text_schema("Header / active titlebar background (`#RRGGBB`)."),
                    "on_band": text_schema("Header / active titlebar foreground (`#RRGGBB`)."),
                    "ok": text_schema("Positive status color (`#RRGGBB`)."),
                    "warn": text_schema("Neutral / warning status color (`#RRGGBB`)."),
                    "bad": text_schema("Negative / error status color (`#RRGGBB`).")
                }
            },
            "apply": {"type": "boolean", "description": "Apply immediately via `plasma-apply-colorscheme` (default true)."}
        }), &[]),
        output: || out(json!({
            "id": {"type": "string"},
            "name": {"type": "string"},
            "path": {"type": "string"},
            "applied": {"type": "boolean"},
            "preset": {"type": ["string", "null"]},
            "palette": {"type": "object"},
            "confirmed_by": {"type": "string"}
        }), &["id", "path", "applied"]),
        run: kde::kde_color_scheme_save,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "kde_wallpaper_save",
        title: "Save or import a KDE wallpaper",
        description: "Copies or moves a wallpaper image (`source_path`: PNG, JPEG, WebP, AVIF, or safe SVG) or saves an inline safe `svg` wallpaper into `~/.local/share/wallpapers/`, and optionally applies it live via `plasma-apply-wallpaperimage`. No root needed; asks the person first.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: false,
        open_world: false,
        input: || obj(json!({
            "source_path": text_schema("Absolute path to an existing PNG, JPEG, WebP, AVIF, or safe SVG wallpaper file."),
            "svg": text_schema("Inline safe SVG wallpaper markup (provide this or `source_path`, not both)."),
            "id": text_schema("Wallpaper filename stem (optional with `source_path`, required with `svg`)."),
            "move_source": {"type": "boolean", "description": "With `source_path`: remove the source file after saving the copy (default false)."},
            "apply": {"type": "boolean", "description": "Apply immediately via `plasma-apply-wallpaperimage` (default true)."},
            "fill_mode": {"type": "string", "enum": crate::ops::kde::WALLPAPER_FILL_MODES, "description": "With `apply` true: how to scale the wallpaper."}
        }), &[]),
        output: || out(json!({
            "id": {"type": "string"},
            "path": {"type": "string"},
            "format": {"type": "string"},
            "bytes": {"type": "integer"},
            "moved": {"type": "boolean"},
            "source_removed": {"type": "boolean"},
            "applied": {"type": "boolean"},
            "fill_mode": {"type": ["string", "null"]},
            "confirmed_by": {"type": "string"}
        }), &["id", "path", "applied"]),
        run: kde::kde_wallpaper_save,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "kde_icon_theme_save",
        title: "Save a custom KDE icon pack",
        description: "Creates or incrementally updates a custom FreeDesktop icon theme under `~/.local/share/icons/<id>/` with inline safe SVG or local PNG/SVG icons (inheriting Breeze/hicolor by default), clears `icon-cache.kcache`, and optionally applies it live. No root needed; asks the person first.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "id": text_schema("Icon theme folder name (e.g. `MyIcons`)."),
            "name": text_schema("Display name in System Settings (defaults to `id`)."),
            "comment": text_schema("Short description (default `Custom KDE icon theme`)."),
            "inherits": {"type": "array", "minItems": 1, "maxItems": 4, "items": {"type": "string"}, "description": "Fallback themes (default [\"breeze-dark\", \"breeze\", \"hicolor\"])."},
            "icons": {
                "type": "array",
                "minItems": 1,
                "maxItems": 64,
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["category", "name"],
                    "properties": {
                        "category": {"type": "string", "enum": crate::ops::kde::ICON_CATEGORIES},
                        "name": text_schema("Icon name without extension (e.g. `folder`, `firefox`)."),
                        "svg": text_schema("Inline safe SVG markup (provide this or `source_path`)."),
                        "source_path": text_schema("Absolute path to a local PNG or safe SVG file.")
                    }
                }
            },
            "apply": {"type": "boolean", "description": "Activate immediately via `kwriteconfig6` and notify running apps (default true)."}
        }), &["id", "icons"]),
        output: || out(json!({
            "id": {"type": "string"},
            "name": {"type": "string"},
            "path": {"type": "string"},
            "inherits": {"type": "array", "items": {"type": "string"}},
            "icons_written": {"type": "array", "items": {"type": "string"}},
            "applied": {"type": "boolean"},
            "cache_cleared": {"type": "boolean"},
            "live_reload": {"type": "object"},
            "confirmed_by": {"type": "string"}
        }), &["id", "path", "applied"]),
        run: kde::kde_icon_theme_save,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "kde_setting_get",
        title: "Read a KDE System Setting",
        description: "Reads one user-scoped KDE Plasma 6 System Settings value from `~/.config/<file>` via `kreadconfig6`. Call without `file` to list allowed config files and common setting keys.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "file": text_schema("Allowed KDE config file name (omit to list allowed files and common keys)."),
            "groups": {"type": "array", "minItems": 1, "maxItems": 6, "items": {"type": "string"}, "description": "Config section path, e.g. [\"General\"] or [\"PlasmaViews\", \"Panel 2\"]."},
            "key": text_schema("Config key name."),
            "default": text_schema("Fallback value if unset.")
        }), &[]),
        output: || out(json!({}), &[]),
        run: kde::kde_setting_get,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "kde_setting_set",
        title: "Change a KDE System Setting",
        description: "Writes or deletes one user-scoped KDE Plasma 6 System Settings key in `~/.config/<file>` via `kwriteconfig6 --notify`, triggering live KWin/KGlobalSettings/ScreenSaver reload where supported. Blocks sensitive credential/restriction keys, needs no root, and asks the person first with before and after values.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "file": text_schema("Writable KDE config file name from `kde_setting_get`."),
            "groups": {"type": "array", "minItems": 1, "maxItems": 6, "items": {"type": "string"}, "description": "Config section path, e.g. [\"NightColor\"]."},
            "key": text_schema("Config key name."),
            "value": text_schema("New value (omit when `delete` is true)."),
            "type": {"type": "string", "enum": crate::ops::kde::SETTING_TYPES, "description": "KConfig value type (default `string`)."},
            "delete": {"type": "boolean", "description": "Delete the key to reset it to the default."},
            "reload": {"type": "boolean", "description": "Trigger live D-Bus reload after writing (default true)."}
        }), &["file", "groups", "key"]),
        output: || out(json!({"file": {"type": "string"}, "groups": {"type": "array"}, "key": {"type": "string"}, "before": {"type": ["string", "null"]}, "after": {"type": ["string", "null"]}, "deleted": {"type": "boolean"}, "live_reload": {"type": "object"}, "confirmed_by": {"type": "string"}}), &["file", "key"]),
        run: kde::kde_setting_set,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "kde_display_get",
        title: "Inspect KDE display outputs",
        description: "Reads connected display outputs, resolutions, scaling, rotation, and enabled state via `kscreen-doctor --json`.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({}), &[]),
        output: || out(json!({}), &[]),
        run: kde::kde_display_get,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "kde_display_set",
        title: "Change a KDE display output",
        description: "Configures a display output via `kscreen-doctor` (enable/disable, mode, scale, rotation). Asks the person first.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: true,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "output": text_schema("Display connector name from `kde_display_get`, e.g. `HDMI-A-1`."),
            "enable": {"type": "boolean", "description": "Enable or disable the output."},
            "mode": text_schema("Mode index (e.g. `1`) or `WxH` / `WxH@Hz` (e.g. `1920x1080@60`)."),
            "scale": {"type": "number", "minimum": 0.5, "maximum": 4.0, "description": "Scale factor."},
            "rotation": {"type": "string", "enum": crate::ops::kde::DISPLAY_ROTATIONS}
        }), &["output"]),
        output: || out(json!({"output": {"type": "string"}, "applied": {"type": "array"}, "confirmed_by": {"type": "string"}}), &["output"]),
        run: kde::kde_display_set,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "kde_power_get",
        title: "Inspect power profile",
        description: "Reads the active and available power profiles via `powerprofilesctl`.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: true,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({}), &[]),
        output: || out(json!({"active": {"type": "string"}, "available": {"type": "array", "items": {"type": "string"}}}), &["active", "available"]),
        run: kde::kde_power_get,
    },
    #[cfg(feature = "system")]
    Tool {
        name: "kde_power_set",
        title: "Change power profile",
        description: "Switches the system power profile (`power-saver`, `balanced`, or `performance`) via `powerprofilesctl`. Asks the person first.",
        side: Side::Agent,
        visible_to: &[Side::Agent],
        shows: false,
        read_only: false,
        destructive: false,
        idempotent: true,
        open_world: false,
        input: || obj(json!({
            "profile": {"type": "string", "enum": crate::ops::kde::POWER_PROFILES}
        }), &["profile"]),
        output: || out(json!({"profile": {"type": "string"}, "before": {"type": ["string", "null"]}, "confirmed_by": {"type": "string"}}), &["profile"]),
        run: kde::kde_power_set,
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

/// The tools this server offers: all but `rules` on a computer without
/// recagent, and those of the firewall that is not here.
pub(crate) fn offered() -> impl Iterator<Item = &'static Tool> {
    TOOLS
        .iter()
        .filter(|tool| tool.name != "rules" || has_rules())
        .filter(|tool| !tool.name.starts_with("login_page_") || has_login_page())
        .filter(|tool| !tool.name.starts_with("kde_") || has_kde())
        .filter(|tool| has_firewall_tool(tool.name))
}

/// Whether KDE Plasma 6 was here when the server started, and with it the
/// `kde_*` tools, instructions bullet, and `kde-personalization` skill.
pub(crate) fn has_kde() -> bool {
    #[cfg(feature = "system")]
    {
        kde::offered()
    }
    #[cfg(not(feature = "system"))]
    {
        false
    }
}

/// Whether `reclogin-page` was here when the server started, and with it the
/// `login_page_*` tools.
pub(crate) fn has_login_page() -> bool {
    #[cfg(feature = "system")]
    {
        login_page::offered()
    }
    #[cfg(not(feature = "system"))]
    {
        false
    }
}

/// The one firewall's tools: recfirewall's, or else the tool of firewalld.
fn has_firewall_tool(name: &str) -> bool {
    #[cfg(feature = "system")]
    if name.starts_with("firewall") {
        return (name == "firewall") == crate::ops::firewalld::instead();
    }
    let _ = name;
    true
}

/// Whether recagent was here when the server started, and with it `rules`.
pub(crate) fn has_rules() -> bool {
    #[cfg(feature = "system")]
    {
        rules::offered()
    }
    #[cfg(not(feature = "system"))]
    {
        false
    }
}

/// Call a tool by its name.
pub fn call(
    name: &str,
    args: &Value,
    surface: &Surface,
    options: &Options,
    host: &Host,
) -> Result<Reply, Stop> {
    let tool = offered().find(|tool| tool.name == name).ok_or_else(|| {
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

/// What recfirewall's answers share: what to do next, and, where the call
/// failed, the error in place of the rest.
#[cfg(feature = "system")]
fn firewall_out(mut properties: Value, required: &[&str]) -> Value {
    properties["next"] = json!({"type": "array", "items": {"type": "object"}});
    properties["error"] = json!({"type": "object", "properties": {
        "kind": {"type": "string"}, "message": {"type": "string"}, "argument": {"type": "string"},
        "line": {"type": ["integer", "null"]}, "next": {"type": "array"}
    }});
    out(properties, required)
}

#[cfg(feature = "system")]
fn firewall_state_out() -> Value {
    firewall_out(
        json!({
            "active": {"type": "string"}, "reason": {"type": "string"}, "locked": {"type": ["boolean", "null"]},
            "open": {"type": "array"}, "listening_but_closed": {"type": "array"},
            "other_rules": {"type": ["array", "null"]}, "refused_lately": {"type": ["array", "null"]},
            "file_mistake": {"type": "object"}, "left_from_firewalld": {"type": "array"}
        }),
        &["active", "open"],
    )
}

#[cfg(feature = "system")]
fn firewall_change_out() -> Value {
    firewall_out(
        json!({
            "changed": {"type": "boolean"}, "preview": {"type": "boolean"}, "listening": {"type": ["string", "null"]},
            "before": {"type": "array"}, "after": {"type": "array"}, "confirmed_by": {"type": "string"}
        }),
        &["changed", "preview", "before", "after"],
    )
}

#[cfg(feature = "system")]
fn firewall_check_out() -> Value {
    firewall_out(
        json!({
            "cause": {"type": "string"}, "port": {"type": "string"}, "from": {"type": ["string", "null"]},
            "listening": {"type": ["string", "null"]}, "open": {"type": "array"},
            "refused_lately": {"type": ["array", "null"]}, "active": {"type": "string"}
        }),
        &["cause", "port"],
    )
}

/// The answer of the tools in `tools/change.rs`.
#[cfg(feature = "system")]
fn changed() -> Value {
    out(json!({"done": {"type": "string"}, "confirmed_by": {"type": "string"}}), &["done", "confirmed_by"])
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

#[cfg(feature = "system")]
fn tell_person(arguments: &Value, _: &Caller) -> Out {
    let given = args(arguments, "tell_person", &["message", "urgent"])?;
    let message = clean::plain(given.need("message")?);
    let message = message.trim();
    if message.is_empty() {
        return Err(bad("`message` is empty."));
    }
    let length = message.chars().count();
    if length > crate::messages::LONGEST {
        return Err(bad(format!(
            "`message` has {length} characters, and {} fit. Say it shorter; the rest can wait for the chat.",
            crate::messages::LONGEST
        )));
    }
    crate::messages::tell(message, given.flag("urgent")?).map_err(failed)?;
    Ok(Reply {
        text: "Sent. Whether the person has seen it cannot be known from here.".to_string(),
        structured: json!({"sent": true}),
        images: Vec::new(),
    })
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

    /// `for`: whether the call is about the system's own software.
    fn everyone(&self) -> Result<bool, Stop> {
        match self.0.get("for") {
            None | Some(Value::Null) => Ok(false),
            Some(Value::String(who)) if who == "me" => Ok(false),
            Some(Value::String(who)) if who == "everyone" => Ok(true),
            Some(_) => Err(bad("`for` is `me` or `everyone`.")),
        }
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
    if seconds >= 3600 && seconds.is_multiple_of(3600) {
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
        images: Vec::new(),
    })
}

#[cfg(feature = "system")]
fn reply_with_images(doc: Doc, structured: Value, images: Vec<ImageBlock>) -> Out {
    Ok(Reply {
        text: doc.finish(),
        structured,
        images,
    })
}

// ------------------------------------------------------------------ the world

/// What Recipe knows of one recipe, from `recipe info --json` and the list.
#[derive(Debug, Clone)]
struct Facts {
    name: String,
    version: String,
    source: String,
    /// The source in words for a person: LevitateOS's, or that it is not.
    from: String,
    approval: String,
    sha256: String,
    /// `deps` and `build_deps`, as names.
    needs: Vec<String>,
    hosts: Vec<String>,
    download_max: Option<u64>,
    memory_mib: Option<u64>,
    timeout_secs: Option<u64>,
    in_ginux: bool,
    /// The programs it starts may reach any address, as Recipe says.
    any_address: bool,
    /// Why not, in Recipe's words, when it cannot run here or for this account.
    why_not: Option<String>,
    /// See [`system_part`].
    system_part: bool,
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
    /// Recipe files that Recipe could not read, as `path` and `problem`.
    problems: Vec<Value>,
    /// It is the system's own catalog, for software for everyone.
    everyone: bool,
}

fn world(caller: &Caller) -> Result<World, Stop> {
    world_for(caller, false)
}

/// Which root's programs for everyone are meant, on a computer with two.
#[derive(Clone, Copy)]
enum Root {
    /// What runs now.
    Running,
    /// What the next change goes into.
    #[cfg(feature = "system")]
    Changed,
}

/// The programs in Recipe's answer to `recipe.installed`. For an account, and
/// for everyone on a computer with one root, it is one list. With two roots it
/// is one for each, under `booted` and `other`. The release itself, which is
/// in the system's list and is no program, is left out.
fn programs_in(answer: &Value, root: Root) -> Result<Vec<&Value>, Stop> {
    let two = match root {
        Root::Running => &answer["booted"]["packages"],
        #[cfg(feature = "system")]
        Root::Changed => &answer["other"]["packages"],
    };
    let list = two.as_array().or_else(|| answer["packages"].as_array()).ok_or_else(|| {
        Stop::from(Failure::new(FailureKind::Failed, "Recipe's list of installed programs has another form than this recmcp knows."))
    })?;
    Ok(list.iter().filter(|package| package["release"].as_bool() != Some(true)).collect())
}

/// Recipe's list of recipes. Its `state` is that of the account that asks, so
/// for everyone it is put right from what the running system has.
fn catalog(caller: &Caller, everyone: bool) -> Result<Value, Stop> {
    if !everyone {
        return read(caller, "recipe.list", json!({}));
    }
    let mut list = read(caller, "recipe.list", json!({"place": "everyone"}))?;
    let answer = read(caller, "recipe.installed", json!({"place": "everyone"}))?;
    let programs = programs_in(&answer, Root::Running)?;
    // Two sources can have a recipe of one name: the program is the one of the
    // file it was installed from, named as it was seen from the other root.
    let from = |package: &Value, entry: &Value| {
        package["name"] == entry["name"]
            && matches!((package["recipe"].as_str(), entry["path"].as_str()), (Some(file), Some(path)) if file.ends_with(path) || path.ends_with(file))
    };
    let recipes = list["recipes"].as_array().cloned().unwrap_or_default();
    let known: Vec<bool> = programs.iter().map(|package| recipes.iter().any(|entry| from(package, entry))).collect();
    for entry in list["recipes"].as_array_mut().into_iter().flatten() {
        let version = programs
            .iter()
            .zip(&known)
            .find(|(package, known)| if **known { from(package, entry) } else { package["name"] == entry["name"] })
            .map(|(package, _)| package["version"].clone());
        entry["state"] = json!(if version.is_some() { "installed" } else { "none" });
        entry["installed_version"] = version.unwrap_or(Value::Null);
    }
    Ok(list)
}

/// The catalog of this account's recipes, or of the system's own.
fn world_for(caller: &Caller, everyone: bool) -> Result<World, Stop> {
    let list = catalog(caller, everyone)?;
    Ok(World {
        entries: list["recipes"].as_array().cloned().unwrap_or_default(),
        sources: list["sources"].as_array().cloned().unwrap_or_default(),
        problems: list["problems"].as_array().cloned().unwrap_or_default(),
        everyone,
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
            [] if self.problem_of(name).is_some() => {
                let mut text = format!("There is a recipe file for `{}`, and Recipe cannot read it.\n", word(name, 80));
                text.push_str(&clean::quoted("Recipe", &self.problem_of(name).unwrap_or_default(), 1_000));
                Err(refused(text))
            }
            [] if self.everyone => Err(refused(format!(
                "There is no recipe called `{}` in the system's own sources. `find_recipes` with `for` `everyone` searches them by words. If it should be there, write it (skill `write-a-recipe`) and put it for everyone with `put_recipe`.",
                word(wanted, 80)
            ))),
            [] => Err(refused(format!(
                "There is no recipe called `{}`. `find_recipes` searches the added sources by words. If it should be there, write its recipe (skill `write-a-recipe`) and add its folder with `change_sources`.",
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

    /// Why the recipe file of this name cannot be read, where there is one.
    fn problem_of(&self, name: &str) -> Option<String> {
        let file = format!("/{name}.rhai");
        self.problems
            .iter()
            .find(|problem| text_of(problem, "path").ends_with(&file))
            .map(|problem| format!("{}: {}", text_of(problem, "path"), text_of(problem, "problem")))
    }

    fn source(&self, name: &str) -> &Value {
        self.sources
            .iter()
            .find(|source| source["name"].as_str() == Some(name))
            .unwrap_or(&Value::Null)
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

/// Why a recipe of the list cannot run here or for this account, in Recipe's
/// words.
fn why_not(entry: &Value) -> Option<String> {
    let reason = match (entry["account_reason"].as_str(), entry["runs_here"].as_bool()) {
        (Some(reason), _) => reason,
        (None, Some(true)) => return None,
        _ => entry["not_runnable_reason"].as_str().unwrap_or("it says that it cannot"),
    };
    Some(reason.lines().next().unwrap_or(reason).to_string())
}

/// [`why_not`] where the recipe is for everyone: a recipe made for the whole
/// system is what that is for, and what the account may do does not count.
fn why_not_for(entry: &Value, everyone: bool) -> Option<String> {
    if !everyone {
        return why_not(entry);
    }
    if entry["runs_here"].as_bool() == Some(false) {
        let reason = entry["not_runnable_reason"].as_str().unwrap_or("it says that it cannot");
        return Some(reason.lines().next().unwrap_or(reason).to_string());
    }
    None
}

/// Whether a recipe has results and none of them is a package. Recipe puts
/// only a package in place for one account, so such a recipe, made for the
/// system or for other recipes, would run, say that it is done, and leave
/// nothing. One that another recipe needs is fine.
fn system_part(entry: &Value) -> bool {
    entry["needs"]["outputs"]
        .as_object()
        .is_some_and(|outputs| !outputs.is_empty() && !outputs.contains_key("package"))
}

const SYSTEM_PART: &str = "it is made for a whole system or for other recipes, and puts no program in place for this account";

/// Whether `install` can give this account the program, or with `everyone`
/// the system.
fn can_have(entry: &Value, everyone: bool) -> bool {
    why_not_for(entry, everyone).is_none() && (everyone || !system_part(entry))
}

/// Everything Recipe says about one recipe, which an approval is made from.
fn facts_of(caller: &Caller, world: &World, entry: &Value) -> Result<Facts, Stop> {
    let name = text_of(entry, "name");
    let source = text_of(entry, "source");
    let qualified = if source.is_empty() { name.clone() } else { format!("{source}:{name}") };
    let info = read(
        caller,
        "recipe.info",
        if world.everyone { json!({"name": qualified, "place": "everyone"}) } else { json!({"name": qualified}) },
    )?;
    let about = &info["about"];
    let needs = &info["needs"];
    let from = source_words(world.source(&source));
    let mut deps = texts_of(&info, "deps");
    deps.extend(texts_of(&info, "build_deps"));
    Ok(Facts {
        name: text_of(&info, "name"),
        version: text_of(&info, "version"),
        source,
        from,
        approval: text_of(&info, "approval"),
        sha256: text_of(&info, "sha256"),
        needs: deps,
        hosts: texts_of(needs, "network"),
        download_max: needs["network_max_bytes"].as_u64(),
        memory_mib: needs["memory_mib"].as_u64(),
        timeout_secs: needs["timeout_secs"].as_u64(),
        in_ginux: info["runs_in"].as_str() == Some("ginux"),
        any_address: info["network_note"].is_string(),
        why_not: why_not_for(&info, world.everyone),
        system_part: !world.everyone && system_part(&info),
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

/// A name that was asked for, and the source it is looked for in first when it
/// names none.
type Wanted = (String, Option<String>);

/// The named recipes and everything they need, each read once: the named ones
/// first in the order given, and how many those are; then what they need. The
/// approvals cover all of them, because Recipe asks for every recipe that
/// would run.
fn gather(caller: &Caller, world: &World, wanted: &[Wanted]) -> Result<(Vec<Facts>, usize), Stop> {
    let mut found: Vec<Facts> = Vec::new();
    let mut named = 0;
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut queue: VecDeque<(Wanted, bool)> = wanted.iter().map(|one| (one.clone(), true)).collect();
    while let Some(((wanted, prefer), is_named)) = queue.pop_front() {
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
            queue.push_back(((need.clone(), Some(facts.source.clone())), false));
        }
        named += usize::from(is_named);
        found.push(facts);
    }
    Ok((found, named))
}

/// Refuse what cannot run here, with Recipe's own reason.
fn runnable(facts: &[Facts], named: usize) -> Result<(), Stop> {
    for (index, each) in facts.iter().enumerate() {
        if index < named && each.why_not.is_none() && each.system_part {
            return Err(refused(format!(
                "Nothing was changed. `{}` cannot be installed here: {SYSTEM_PART}. `find_recipes` lists the recipes in the added sources that can be installed here; your own recipes can be added the same way.",
                word(&each.name, 80)
            )));
        }
        let Some(why) = &each.why_not else {
            continue;
        };
        let why = format!("Recipe says: {}", sentence(why, 300));
        let who = if index < named {
            format!("`{}`", word(&each.name, 80))
        } else {
            format!("`{}`, which the programs you asked for need,", word(&each.name, 80))
        };
        return Err(refused(format!(
            "Nothing was changed. {who} cannot run {}. {why} `find_recipes` lists the recipes in the added sources that can be installed here; your own recipes can be added the same way.",
            sys("in this container", "on this system")
        )));
    }
    Ok(())
}

/// Where LevitateOS's recipes are. A source is LevitateOS's when its files come
/// from there, whatever it is called: a folder and a stranger's source can be
/// called `levitate` too.
const LEVITATE: (&str, &str) = (
    "https://raw.githubusercontent.com/LevitateOS/recipes/{rev}/{path}",
    "master",
);

fn is_levitate(source: &Value) -> bool {
    // The release's own recipes, by what Recipe says the source is.
    source["kind"].as_str() == Some("release")
        || (source["files"].as_str(), source["branch"].as_str()) == (Some(LEVITATE.0), Some(LEVITATE.1))
}

/// A source as a question says it: whether it is LevitateOS's, first.
fn source_words(source: &Value) -> String {
    if is_levitate(source) {
        return "from LevitateOS's source".to_string();
    }
    let name = plain_word(&text_of(source, "name"), 60);
    match (source["files"].as_str(), source["path"].as_str()) {
        (Some(files), _) => format!("not from LevitateOS, but from the source {name} at {}", clean::visible(files)),
        (None, Some(path)) => format!("not from LevitateOS, but from the folder {}", clean::visible(path)),
        (None, None) if name.is_empty() => "not from LevitateOS, but from a recipe file on this computer".to_string(),
        (None, None) => format!("not from LevitateOS, but from {name}"),
    }
}

/// A stranger's version, host or name for a question. Nothing that could be
/// read as a sentence of ours fits through: no blank, no comma, no bracket.
pub(crate) fn plain_word(text: &str, most: usize) -> String {
    text.chars()
        .take(most)
        .map(|c| if c.is_ascii_alphanumeric() || "._+~:@/-*[]".contains(c) { c } else { '?' })
        .collect()
}

/// Somebody else's sentence, with one full stop at its end.
fn sentence(text: &str, most: usize) -> String {
    format!("{}.", word(text, most).trim_end_matches(['.', ' ']))
}

/// Text that is not ours in a question: as it is when it is one line, and with
/// a mark before each line when there are more, so that a line of it cannot
/// pass for the question's own.
#[cfg(not(feature = "system"))]
fn marked(text: &str) -> String {
    if text.contains('\n') {
        text.lines().map(|line| format!("| {line}")).collect::<Vec<_>>().join("\n")
    } else {
        text.to_string()
    }
}

/// `host:443` is `host`; another port stays.
fn host_words(host: &str) -> String {
    plain_word(host.strip_suffix(":443").unwrap_or(host), 260)
}

fn change_words(change: &Value) -> String {
    let field = plain_word(&text_of(change, "field"), 40);
    // Lists of hosts, inputs and outputs, and amounts with their unit.
    let list = |key: &str| {
        text_of(change, key)
            .split(", ")
            .map(|one| one.split(' ').map(host_words).collect::<Vec<_>>().join(" "))
            .collect::<Vec<_>>()
    };
    let (before, after) = (list("before"), list("after"));
    let only = |one: &[String], other: &[String]| -> String {
        join_and(&one.iter().filter(|each| !other.contains(each)).cloned().collect::<Vec<_>>())
    };
    let name = match field.as_str() {
        "network" => "the hosts it reaches",
        "network_max_bytes" => "the size of its download",
        "memory_mib" => "its memory",
        "timeout_secs" => "its time",
        "storage_max_bytes" => "its space while it installs",
        "storage_max_objects" => "its number of files while it installs",
        other => other,
    };
    let amount = |text: &str| match text.split_once(' ') {
        Some((number, "bytes")) => number.parse().map_or(text.to_string(), bytes_words),
        Some((number, "s")) => number.parse().map_or(text.to_string(), seconds_words),
        _ => text.to_string(),
    };
    match change["kind"].as_str() {
        Some("added") => format!("{name}: now also {}", only(&after, &before)),
        Some("removed") => format!("{name}: no longer {}", only(&before, &after)),
        _ => format!("{name}: {} became {}", amount(&before.join(", ")), amount(&after.join(", "))),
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
    if clean::visible(&text).len() > QUESTION_MAX {
        return Err(refused(sys(
            "Nothing was changed. The question for this would be longer than the 2 KB a person can check before saying yes. Ask for fewer programs at once, or run a file instead of a long command. What cannot be asked for in less, the person can do in a terminal of this container.",
            "Nothing was changed. The question for this would be longer than the 2 KB a person can check before saying yes. Ask for fewer programs at once. What cannot be asked for in less, the person can do in a terminal of this system.",
        )));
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

/// What each update of the installed programs newly asks for, by name: None
/// where Recipe does not know what the installed version asked for.
type New = BTreeMap<String, Option<Vec<String>>>;

fn new_in(updates: &Value) -> New {
    updates["updates"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|update| {
            let list = update["changes"].as_array().map(|list| list.iter().map(change_words).collect());
            (text_of(update, "name"), list)
        })
        .collect()
}

/// The question of an install, update, download or build, from the facts of
/// every recipe that would run. `new` is what each newer recipe newly asks for.
/// `place` is whose software it becomes.
fn fetch_question(verb: Verb, place: &str, facts: &[Facts], named: usize, new: &New, command: &str) -> Result<Question, Stop> {
    let mut text = format!("{} {place}:\n", verb.word());
    for each in &facts[..named] {
        let version = plain_word(&each.version, 60);
        let versions = match &each.installed_version {
            Some(old) if *old != each.version => format!("{} to {version}", plain_word(old, 60)),
            _ => version,
        };
        text.push_str(&format!("{} {versions}, {}\n", plain_word(&each.name, 130), each.from));
    }
    // Recipe runs what a program needs as well, also when it is installed.
    let along: Vec<String> = facts[named..]
        .iter()
        .map(|each| {
            let one = format!("{} {}", plain_word(&each.name, 130), plain_word(&each.version, 60));
            if facts[..named].iter().any(|main| main.from == each.from) {
                one
            } else {
                format!("{one} ({})", each.from)
            }
        })
        .collect();
    if along.is_empty() {
        text.push_str("No other recipe runs for it.\n");
    } else {
        text.push_str(&format!("These recipes run too, because they are needed: {}.\n", along.join(", ")));
    }
    let mut hosts: BTreeSet<String> = BTreeSet::new();
    let mut total = Some(0u64);
    for each in facts.iter().filter(|each| !each.hosts.is_empty()) {
        hosts.extend(each.hosts.iter().map(|host| host_words(host)));
        // Recipe writes 0 where the recipe names no limit of its own.
        total = match (total, each.download_max.filter(|max| *max > 0)) {
            (Some(total), Some(max)) => Some(total.saturating_add(max)),
            _ => None,
        };
    }
    let list = join_and(&hosts.into_iter().collect::<Vec<_>>());
    match total {
        _ if list.is_empty() => text.push_str("Downloads nothing.\n"),
        Some(total) => text.push_str(&format!("Downloads at most {}, from {list}.\n", bytes_words(total))),
        None => text.push_str(&format!("Downloads from {list}. It names no limit.\n")),
    }
    let ginux: Vec<String> = facts.iter().filter(|each| each.in_ginux).map(|each| plain_word(&each.name, 130)).collect();
    if ginux.is_empty() {
        text.push_str("Starts no program while installing.\n");
    } else {
        text.push_str(&format!("Starts programs while installing, in Ginux: {}.", ginux.join(", ")));
        text.push_str(if facts.iter().any(|each| each.any_address) {
            " These can reach any address on the internet.\n"
        } else {
            "\n"
        });
    }
    for each in facts {
        let name = plain_word(&each.name, 130);
        match new.get(&each.name) {
            Some(Some(list)) if !list.is_empty() => {
                text.push_str(&format!("New in {name} compared with the installed one: {}.\n", list.join("; ")));
            }
            Some(None) => {
                text.push_str(&format!("What is new in {name} compared with the installed one is not known.\n"));
            }
            _ => {}
        }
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

/// `--keep` or `--no-keep`, as a page asked for it, for the command that is shown.
fn keep_shown(args: &Value) -> &'static str {
    match args.get("keep").and_then(Value::as_bool) {
        Some(true) => " --keep",
        Some(false) => " --no-keep",
        None => "",
    }
}

/// Install, download or build: from the named recipes.
fn plan_fetch(caller: &Caller, op: &'static Op, verb: Verb, args: Value, wanted: Vec<String>) -> Result<Plan, Stop> {
    let world = world(caller)?;
    let asked: Vec<Wanted> = wanted.iter().map(|name| (name.clone(), None)).collect();
    let (facts, named) = gather(caller, &world, &asked)?;
    runnable(&facts, named)?;
    // Updates the named ones would be: what they newly ask for.
    let updates = read(caller, "recipe.updates", json!({"place": "me"}))?;
    let new = new_in(&updates);
    if verb == Verb::Install
        && facts[..named]
            .iter()
            .all(|each| each.installed_version.as_deref() == Some(each.version.as_str()) && !new.contains_key(&each.name))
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
    let command = format!("recipe {} {}{}", verb.command(), wanted.join(" "), keep_shown(&args));
    let question = fetch_question(verb, &at(), &facts, named, &new, &command)?;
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
    let new = new_in(&updates);
    let mut left_out: Vec<Value> = Vec::new();
    let mut chosen: Vec<String> = Vec::new();
    if named.is_empty() {
        for (name, new) in &new {
            match new {
                Some(list) if list.is_empty() => chosen.push(name.clone()),
                Some(list) => left_out.push(json!({"name": name, "why": format!("Its newer recipe asks for more: {}. Ask for it by name to include it.", list.join("; "))})),
                None => left_out.push(json!({"name": name, "why": "Recipe has no record of what the installed version asked for, so what is new is not known. Ask for it by name to include it."})),
            }
        }
    } else {
        for name in &named {
            let plain = name.rsplit(':').next().unwrap_or(name);
            if new.contains_key(plain) {
                chosen.push(plain.to_string());
            } else {
                left_out.push(json!({"name": plain, "why": "It has no update here: it is not installed, or its recipe is as new as the installed one."}));
            }
        }
    }
    chosen.sort();
    chosen.dedup();
    let mut args = json!({"place": "me", "names": chosen});
    if let Some(keep) = extra.and_then(|extra| extra.get("keep")) {
        args["keep"] = keep.clone();
    }
    if chosen.is_empty() {
        let why = if left_out.is_empty() {
            "Nothing to update: every program is as new as its recipe."
        } else {
            "Nothing was updated, and nobody was asked."
        };
        return Ok(Plan { op, args, question: None, approvals: Vec::new(), programs: Vec::new(), nothing: Some(why.to_string()), left_out });
    }
    let world = world(caller)?;
    // Recipe updates a program from the source its own list of updates names,
    // or else from the file it was installed from.
    let installed = read(caller, "recipe.installed", json!({"place": "me"}))?;
    let source_of_file = |name: &str| {
        let file = installed["packages"].as_array()?.iter().find(|package| package["name"].as_str() == Some(name))?["recipe"].as_str()?;
        let entry = world.entries.iter().find(|entry| entry["path"].as_str() == Some(file))?;
        entry["source"].as_str().map(str::to_string)
    };
    let asked: Vec<Wanted> = chosen
        .iter()
        .map(|name| {
            let source = all
                .iter()
                .find(|update| update["name"].as_str() == Some(name))
                .and_then(|update| update["source"].as_str())
                .map(str::to_string)
                .or_else(|| source_of_file(name));
            (name.clone(), source)
        })
        .collect();
    let (facts, named) = gather(caller, &world, &asked)?;
    runnable(&facts, named)?;
    let command = format!("recipe update {}{}", chosen.join(" "), keep_shown(&args));
    let question = fetch_question(Verb::Update, &at(), &facts, named, &new, &command)?;
    Ok(Plan {
        op,
        args,
        question: Some(question),
        approvals: approvals_of(&facts),
        programs: facts[..named].iter().map(|each| (each.name.clone(), each.version.clone())).collect(),
        nothing: None,
        left_out,
    })
}

fn plan_remove(caller: &Caller, op: &'static Op, args: Value, wanted: Vec<String>, only_program: bool) -> Result<Plan, Stop> {
    let world = world(caller)?;
    let installed = world.installed();
    let mut text = format!("Remove {}:\n", off());
    let mut programs = Vec::new();
    let mut stays: BTreeSet<String> = BTreeSet::new();
    let mut unknown: Vec<String> = Vec::new();
    for name in &wanted {
        let plain = name.rsplit(':').next().unwrap_or(name);
        let Some(version) = installed.get(plain) else {
            return Err(refused(format!(
                "`{}` is not installed, so there is nothing to remove. `installed` lists what is.",
                word(plain, 80)
            )));
        };
        if programs.iter().any(|(known, _)| known == plain) {
            continue;
        }
        text.push_str(&format!("{} {}\n", plain_word(plain, 130), plain_word(version, 60)));
        programs.push((plain.to_string(), version.clone()));
        match world.pick(name, None) {
            Ok(entry) => stays.extend(texts_of(&entry["about"], "keeps").iter().map(|keep| word(keep, 200))),
            Err(_) => unknown.push(plain_word(plain, 130)),
        }
    }
    let several = programs.len() > 1;
    let stays: Vec<String> = stays.into_iter().collect();
    if !stays.is_empty() {
        text.push_str(&format!("{} that these stay: {}.\n", if several { "Their recipes say" } else { "Its recipe says" }, stays.join(", ")));
    }
    if !unknown.is_empty() {
        text.push_str(&format!("The folders that stay are not known for: {}.\n", unknown.join(", ")));
    }
    text.push_str(match (only_program, several) {
        (true, false) => "Its downloads and build material stay.\n",
        (true, true) => "Their downloads and build material stay.\n",
        (false, false) => "Its downloads and build material go too. What it wrote in the home folder stays.\n",
        (false, true) => "Their downloads and build material go too. What they wrote in the home folder stays.\n",
    });
    text.push_str(&format!("Command: recipe remove {}{}", wanted.join(" "), if only_program { " --keep" } else { "" }));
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

/// Deleting the downloads or the build material of one program. The recipe may
/// have a cleanup function of its own, which Recipe runs then.
fn plan_cleanup(caller: &Caller, op: &'static Op, args: Value) -> Result<Plan, Stop> {
    let name = text_of(&args, "name");
    let world = world(caller)?;
    let facts = facts_of(caller, &world, world.pick(&name, None)?)?;
    let (part, flag) = match args["what"].as_str() {
        Some("downloads") => ("downloads", " --downloads"),
        Some("build") => ("build material", " --build"),
        _ => ("downloads and build material", ""),
    };
    let hosts: Vec<String> = facts.hosts.iter().map(|host| host_words(host)).collect();
    let text = format!(
        "Delete the {part} of a program {}:\n{} {}, {}\nA recipe may have a cleanup of its own, and that runs with it. This one may reach {}{}.\nCommand: recipe cleanup {name}{flag}",
        at(),
        plain_word(&facts.name, 130),
        plain_word(&facts.version, 60),
        facts.from,
        if hosts.is_empty() { "no host".to_string() } else { join_and(&hosts) },
        if facts.in_ginux { ", and start programs in Ginux" } else { "" },
    );
    let mut plan = plan_simple(op, args, text, "Delete them", "Do not delete them")?;
    // The yes is for the recipe as it is now, as with an install.
    plan.approvals = approvals_of(&[facts]);
    Ok(plan)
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

fn plan_source(op: &'static Op, args: Value) -> Result<Plan, Stop> {
    let everyone = args.get("place").and_then(Value::as_str) == Some("everyone");
    let here = if everyone { format!("for everyone on {}", mcp::system()) } else { at() };
    // What the person types: root's, for the system's own sources.
    let sudo = if everyone { crate::skills::here("sudo ") } else { String::new() };
    let then = if everyone {
        "Recipes from it can then be installed for everyone, and Recipe runs them as root."
    } else {
        "Recipes from it can then be found and installed. Each install is asked about again, and says that the recipe is from this source."
    };
    let one = |key: &str| args.get(key).and_then(Value::as_str).map(clean::visible);
    match op.name {
        "recipe.source-add" => {
            let (what, command) = match (one("address"), one("folder")) {
                (Some(address), None) => {
                    // A letter of another alphabet can look like one of these,
                    // and some letters cannot be seen at all.
                    let plain = args["address"].as_str().is_some_and(|raw| raw.bytes().all(|byte| byte.is_ascii_graphic()));
                    if !plain {
                        return Err(bad("The address has characters that are not plain ASCII letters, digits and signs, and the person could take it for another one. Write it in its `xn--` form."));
                    }
                    match one("branch") {
                        Some(branch) => (format!("Address: {address}\nBranch: {branch}"), format!("{sudo}recipe source add {address} --branch {branch}")),
                        None => (format!("Address: {address}"), format!("{sudo}recipe source add {address}")),
                    }
                }
                (None, Some(folder)) => (format!("Folder: {folder}"), format!("{sudo}recipe source add --path {folder}")),
                _ => return Err(bad("`add` needs an `address` or a `folder`, one of the two.")),
            };
            plan_simple(
                op,
                args,
                format!("Add a source of recipes {here}:\n{what}\n{then}\nCommand: {command}"),
                "Add it",
                "Do not add it",
            )
        }
        "recipe.source-remove" => {
            let name = one("name").unwrap_or_default();
            plan_simple(
                op,
                args,
                format!("Remove the source of recipes {name} {here}.\nPrograms already installed from it stay.\nCommand: {sudo}recipe source remove {name}"),
                "Remove it",
                "Do not remove it",
            )
        }
        // Asked about only for everyone: root fetches from the sources' addresses.
        "recipe.refresh" => {
            let (what, command) = match one("source") {
                Some(source) if source == "system" => ("the signed list of the system's programs".to_string(), crate::skills::here("sudo recipe refresh system")),
                Some(source) => (format!("the list of the source {source}"), crate::skills::here("sudo ") + &format!("recipe refresh {source}")),
                None => ("the lists of every remote source of the system, and the signed list of its programs".to_string(), crate::skills::here("sudo recipe refresh")),
            };
            plan_simple(
                op,
                args,
                format!("Fetch {what} {here}.\nRoot fetches them from the sources' addresses, and the recipes they name can then be installed for everyone. Nothing is installed.\nCommand: {command}"),
                "Fetch it",
                "Do not fetch it",
            )
        }
        _ => Err(bad("That is not a change of sources.")),
    }
}

/// The plan of any change of the table that a tool or a page may ask for.
fn plan_op(caller: &Caller, op: &'static Op, args: &Value) -> Result<Plan, Stop> {
    if args.get("place").and_then(Value::as_str) == Some("everyone") {
        // On a full system `ask::need` goes on: the grant decides, and the
        // helper holds the change to it.
        #[cfg(feature = "system")]
        return system::plan_everyone(caller, op, args);
        #[cfg(not(feature = "system"))]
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
        "recipe.source-add" | "recipe.source-remove" => plan_source(op, args),
        "recipe.remove-image" => plan_simple(
            op,
            args,
            format!("Delete the build image {}:\nRecipe's cached image for building programs. It is downloaded again when a recipe needs it.\nCommand: recipe runtime remove", at()),
            "Delete it",
            "Do not delete it",
        ),
        "recipe.cleanup" if args["name"].is_string() => plan_cleanup(caller, op, args),
        "recipe.cleanup" | "recipe.cleanup-logs" | "recipe.refresh" => Ok(Plan {
            op,
            args,
            question: None,
            approvals: Vec::new(),
            programs: Vec::new(),
            nothing: None,
            left_out: Vec::new(),
        }),
        other => Err(bad(format!(
            "`{}` is not a change a page may ask for here.",
            word(other, 60)
        ))),
    }
}

/// What came of asking, and doing.
struct Started {
    run: Option<String>,
    answer: Option<Value>,
    confirmed: ConfirmedBy,
    /// Only the commands and files of a container have passes.
    #[cfg(not(feature = "system"))]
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
    #[cfg(not(feature = "system"))]
    let pass = allowed.new_pass().map(str::to_string);
    match allowed.carry_out()? {
        Done::Run(new) => Ok(Started {
            run: Some(new.run),
            answer: None,
            confirmed,
            #[cfg(not(feature = "system"))]
            pass,
        }),
        Done::Answer(value) => Ok(Started {
            run: None,
            answer: Some(value),
            confirmed,
            #[cfg(not(feature = "system"))]
            pass,
        }),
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

/// What is next for a run that goes on. A host that declared tasks is given one
/// in place of this answer, and the agent need not ask for the end.
fn next_line(caller: &Caller, id: &str) -> String {
    if caller.side == Side::Agent && caller.host.gives_task(id) {
        format!("{FOLLOWED} and brings its end. Until then `run_status` with run=\"{id}\" shows how far it is.")
    } else {
        format!("Next: `run_status` with run=\"{id}\" and wait_secs=45.")
    }
}

/// How the run of a change that was just started is doing, when it ended at
/// once: a change that Recipe refused before it began says so.
fn quick(caller: &Caller, id: &str) -> Result<Option<Value>, Stop> {
    let look = run::read(id, u64::MAX, Duration::from_secs(3), &|| caller.host.waits_for(id))?;
    if look.run.running {
        return Ok(None);
    }
    let facts = run_facts(&look.run);
    if facts["state"] == "finished" {
        return Ok(Some(facts));
    }
    let (ours, mut theirs) = why_it_failed(&look.run);
    if theirs.is_empty() {
        // Nothing but its last lines says why.
        let lines = run::read(id, 0, Duration::ZERO, &|| false)?.lines;
        let said: Vec<String> = lines.iter().filter_map(|line| render_line(line, true)).map(|(_, text)| text).collect();
        theirs = said[said.len().saturating_sub(3)..].join("\n");
    }
    let mut text = format!("{ours} Run {id} has the details.");
    if !theirs.is_empty() {
        text.push('\n');
        text.push_str(&clean::quoted("Recipe's errors", &theirs, 2_000));
    }
    Err(Stop::Failed(Failure::new(FailureKind::Failed, text)))
}

/// What went wrong with a run that did not finish: in words of ours, and what
/// Recipe said about each program, which may repeat a recipe's own words.
fn why_it_failed(listed: &ListedRun) -> (String, String) {
    let answer = listed.end.as_ref().and_then(|end| end.answer.as_ref());
    if let Some(answer) = answer {
        if answer["failure"]["kind"].as_str() == Some("not_approved") {
            return ("The recipe changed after the person was asked, so Recipe started nothing and nothing was changed. Ask again with the same call.".to_string(), String::new());
        }
        let failures: Vec<String> = answer["outcomes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|outcome| outcome["ok"].as_bool() == Some(false))
            .map(|outcome| format!("{}: {}", word(&text_of(outcome, "name"), 80), word(&text_of(outcome, "error"), 300)))
            .collect();
        if !failures.is_empty() {
            return ("Not everything was done.".to_string(), failures.join("\n"));
        }
    }
    let ours = match listed.end.as_ref() {
        Some(end) => match (end.signal, end.code) {
            (Some(_), None) => "It was stopped.".to_string(),
            (Some(signal), Some(_)) => format!("It was ended by signal {signal}, which nobody here asked for: it crashed, or the system or somebody else ended it."),
            (None, code) => format!("It ended with exit code {}.", code.unwrap_or(-1)),
        },
        None => "It was cut off.".to_string(),
    };
    (ours, String::new())
}

/// The answer of install, update and remove after a run began.
fn started_reply(
    caller: &Caller,
    plan: &Plan,
    started: Started,
    present: &str,
) -> Out {
    started_reply_with(caller, plan, started, present, &[])
}

/// [`started_reply`], with more to say before what is next.
fn started_reply_with(
    caller: &Caller,
    plan: &Plan,
    started: Started,
    present: &str,
    more: &[String],
) -> Out {
    let Some(id) = started.run.clone() else {
        return Err(failed("The change did not start a run. This is a fault in this program."));
    };
    let ended = quick(caller, &id)?;
    let mut doc = Doc::new();
    let list: Vec<String> = plan
        .programs
        .iter()
        .map(|(name, version)| format!("{} {}", word(name, 80), word(version, 40)).trim_end().to_string())
        .collect();
    doc.line(format!("{present} {}. Run {id}.", list.join(", ")));
    let said = confirmed_words(started.confirmed);
    if !said.is_empty() {
        doc.line(said);
    }
    for line in more {
        doc.line(line);
    }
    if ended.is_some() {
        doc.line("It has already finished, and it went well.");
    } else {
        doc.line(next_line(caller, &id));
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
    let a = args(arguments, "install", &takes(&["names"]))?;
    let names = a.names("names", 10)?;
    if names.is_empty() {
        return Err(bad("`names` needs one to ten recipe names."));
    }
    #[cfg(feature = "system")]
    if a.everyone()? {
        return system::install_everyone(caller, names);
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
    let a = args(arguments, "update", &takes(&["names"]))?;
    let names = a.names("names", 10)?;
    #[cfg(feature = "system")]
    if a.everyone()? {
        return system::update_everyone(caller, names);
    }
    let op = op_named(caller, "recipe.update")?;
    let plan = plan_update(caller, op, names, None)?;
    if plan.nothing.is_some() {
        return nothing_reply(&plan);
    }
    let started = go(caller, "update", &plan, None)?;
    started_reply(caller, &plan, started, "Updating")
}

fn remove(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "remove", &takes(&["names", "keep_files"]))?;
    let names = a.names("names", 10)?;
    if names.is_empty() {
        return Err(bad("`names` needs one to ten program names."));
    }
    let keep = a.flag("keep_files")?;
    #[cfg(feature = "system")]
    if a.everyone()? {
        return system::remove_everyone(caller, names, keep);
    }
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
    let a = args(arguments, "change_sources", &takes(&["action", "address", "branch", "folder", "name"]))?;
    #[cfg_attr(not(feature = "system"), allow(unused_mut))]
    let (op, mut change) = match a.need("action")? {
        "add" => {
            let mut change = Map::new();
            for key in ["address", "branch", "folder"] {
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
    #[cfg(feature = "system")]
    if a.everyone()? || change["source"] == "system" {
        // The signed list of the system's programs is root's alone to fetch.
        change["place"] = json!("everyone");
    }
    let op = op_named(caller, op)?;
    let plan = plan_op(caller, op, &change)?;
    let started = go(caller, "change_sources", &plan, None)?;
    run_only(caller, started, "Changing the sources.")
}

fn clean_up(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "clean_up", &takes(&["what", "name"]))?;
    #[cfg_attr(not(feature = "system"), allow(unused_mut))]
    let (op, mut change) = match a.need("what")? {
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
    #[cfg(feature = "system")]
    if a.everyone()? {
        if a.text("name")?.is_some() {
            return Err(refused("`name` is only for your own software (`for` `me`): for everyone the recipe's own cleanup would run as root. Call `clean_up` with `for` `everyone` and no `name`, which cleans all of it. Nothing was changed."));
        }
        change["place"] = json!("everyone");
    }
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
        "It has already finished, and it went well.".to_string()
    } else {
        next_line(caller, &id)
    });
    reply(doc, json!({"run": id}))
}

// ---------------------------------------------------------------- the commands

#[cfg(not(feature = "system"))]
fn run_command(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "run_command", &["command", "folder", "input", "wait_secs", "pass"])?;
    let command = a.need("command")?.to_string();
    let wait = a.number("wait_secs", 0, 45)?.unwrap_or(20);
    let mut change = Map::new();
    change.insert("command".to_string(), json!(command));
    // The folder in the question is the one it starts in, also when none was
    // named and /work comes or goes before the answer.
    let folder = match a.text("folder")? {
        Some(folder) => folder.to_string(),
        None => container::default_folder().display().to_string(),
    };
    change.insert("folder".to_string(), json!(folder));
    if let Some(input) = a.text("input")? {
        change.insert("input".to_string(), json!(input));
    }
    let op = op_named(caller, "command.run")?;
    let change = Value::Object(change);
    // The same checks as the run's, before anybody is asked.
    ops::check(op, &change, By::Agent)?;
    let folder = std::path::PathBuf::from(folder);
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
        clean::visible(&folder.display().to_string()),
        marked(&command)
    );
    if let Some(input) = a.text("input")? {
        text.push_str(&if input.is_empty() {
            "It is given nothing to read.\n".to_string()
        } else {
            format!("It is given this to read:\n{}\n", input.lines().map(|line| format!("| {line}")).collect::<Vec<_>>().join("\n"))
        });
    }
    let work = std::path::Path::new("/work");
    let and_work = if work.is_dir() && !home.starts_with(work) { " and /work" } else { "" };
    text.push_str(&format!(
        "It can read and change everything in {}{and_work}, and reach the network.",
        word(&home.display().to_string(), 120)
    ));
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
    let mut view = run_view(&id, None, Duration::from_secs(wait), &|| caller.host.waits_for(&id))?;
    // A pass is told once, so its answer goes to the agent as it is.
    if view.structured["state"] == "running" && started.pass.is_none() {
        caller.host.gives_task(&id);
    }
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

/// The text of a file for the question: whole when it is short, else its
/// beginning and how much of it is not shown.
#[cfg(not(feature = "system"))]
fn file_shown(text: &str) -> String {
    const SHOWN: usize = 900;
    const LINES: usize = 30;
    if text.is_empty() {
        return "It will be empty.".to_string();
    }
    let mut shown = String::new();
    let mut read = 0;
    for (number, line) in text.split_inclusive('\n').enumerate() {
        if number == LINES {
            return format!("It begins as below. {} more bytes are not shown.\n{}", text.len() - read, shown.trim_end_matches('\n'));
        }
        let mut line_shown = String::from("| ");
        for c in line.trim_end_matches('\n').chars() {
            if shown.len() + line_shown.len() > SHOWN {
                shown.push_str(&line_shown);
                return format!("It begins as below. {} more bytes are not shown.\n{shown}", text.len() - read);
            }
            line_shown.push_str(&clean::visible(&c.to_string()));
            read += c.len_utf8();
        }
        read += line.len() - line.trim_end_matches('\n').len();
        shown.push_str(&line_shown);
        shown.push('\n');
    }
    format!("The whole of it:\n{}", shown.trim_end_matches('\n'))
}

#[cfg(not(feature = "system"))]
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
        clean::visible(&plan.at.display().to_string()),
        mcp::system(),
        account_name(),
        text.len()
    );
    ask.push_str(match &plan.replaces {
        Some(old) => format!("It replaces the file that is there now (sha256 {}…).\n", &old[..12.min(old.len())]),
        None => "No file is there now.\n".to_string(),
    }.as_str());
    ask.push_str(&file_shown(&text));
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
    } else if state == "failed" {
        // A stopped Recipe or recab ends with its own exit code, which the
        // run's record does not tell from a failure.
        format!("Run {id} ended after it was asked to stop.")
    } else {
        format!("Run {id} is {state}.")
    });
    let state = if look.run.running { "stopping".to_string() } else if state == "failed" { "ended".to_string() } else { state };
    reply(doc, json!({"run": id, "state": state}))
}

// ----------------------------------------------------------------- run status

/// Whether Recipe or recab itself says that it ended because it was told to
/// stop: Recipe in its result, recab with its exit code for that.
fn says_stopped(record: &RunRecord, end: &RunEnd) -> bool {
    const RECAB_STOPPED: i32 = 23;
    if record.op.starts_with("recab.") {
        return end.code == Some(RECAB_STOPPED);
    }
    record.op.starts_with("recipe.")
        && end.code != Some(0)
        && end.answer.as_ref().is_some_and(|answer| answer["stopped"] == true)
}

/// The state, step and result of a run, from its record and its events.
pub(crate) fn run_facts(listed: &ListedRun) -> Value {
    let record = &listed.record;
    let state = if listed.running {
        "running"
    } else {
        match &listed.end {
            Some(end) if (end.signal.is_some() && end.code.is_none()) || says_stopped(record, end) => "stopped",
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
    if let Some(who) = &record.confirmed_by {
        facts["confirmed_by"] = json!(who);
    }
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
        let (ours, _) = why_it_failed(listed);
        // Ours only: what Recipe says stands marked in the words.
        facts["why"] = json!(ours);
    }
    facts
}

/// Where a run is, as the events of Recipe and recab say it.
#[derive(Debug, Clone, Default)]
pub(crate) struct Step {
    step: Option<String>,
    /// How much of what this step fetches is there: percent, bytes and total.
    progress: Option<Value>,
    /// Which step of how many, where the program counts them.
    pub(crate) of: Option<(u64, u64)>,
}

impl Step {
    /// The next event of a run of `op`. Only Recipe's and recab's own runs are
    /// read this way: a command's output is text, however it looks.
    pub(crate) fn hear(&mut self, op: &str, event: &Value) {
        let (done, total) = match (op.split('.').next(), event["event"].as_str()) {
            (Some("recipe"), Some("step")) => {
                self.step = Some(format!(
                    "{}: {} {}",
                    word(&text_of(event, "recipe"), 80),
                    word(&text_of(event, "step"), 40),
                    word(&text_of(event, "status"), 20)
                ));
                self.progress = None;
                return;
            }
            (Some("recab"), Some("step")) if event["text"].is_string() => {
                self.step = Some(word(&text_of(event, "text"), 120));
                self.of = event["n"].as_u64().zip(event["of"].as_u64()).filter(|(n, of)| n <= of);
                self.progress = None;
                return;
            }
            (Some("recipe"), Some("fetch")) => ("bytes", "total"),
            (Some("recab"), Some("progress")) => ("done", "total"),
            _ => return,
        };
        let (done, total) = (event[done].as_u64().unwrap_or(0), event[total].as_u64().unwrap_or(0));
        if let Some(percent) = done.saturating_mul(100).checked_div(total) {
            self.progress = Some(json!({"percent": percent.min(100), "bytes": done, "total": total}));
        }
    }

    pub(crate) fn percent(&self) -> Option<u64> {
        self.progress.as_ref()?["percent"].as_u64()
    }

    /// The step and how far it is, in one line.
    pub(crate) fn words(&self) -> Option<String> {
        let step = self.step.clone()?;
        Some(match self.percent() {
            Some(percent) => format!("{step}, {percent}%"),
            None => step,
        })
    }
}

/// The step and progress a run's events say, from the whole of its output.
fn step_of(listed: &ListedRun) -> (Option<String>, Option<Value>) {
    if listed.record.op == "command.run" {
        return (None, None);
    }
    let mut step = Step::default();
    let _ = run::each_line(&listed.record.id, |line| {
        if let OutputLine::Event { event, .. } = &line {
            step.hear(&listed.record.op, event);
        }
    });
    (step.step, step.progress)
}

/// A run in one line: what it does, its state, and how far it is.
fn head_words(listed: &ListedRun, facts: &Value, step: &Option<String>, progress: &Option<Value>) -> String {
    let mut head = format!("Run {}: {}. {}", listed.record.id, word(&listed.record.title, 120), state_words(facts));
    if let Some(signal) = listed.end.as_ref().and_then(|end| end.signal) {
        if facts["state"] == "failed" {
            head.push_str(&format!(" Signal {signal} ended it, which nobody here asked for."));
        }
    }
    if let Some(step) = step {
        if facts["state"] == "running" {
            head.push_str(&format!(" Step: {}.", step.trim_end_matches('.')));
        }
    }
    if let Some(percent) = progress.as_ref().and_then(|progress| progress["percent"].as_u64()) {
        let what = if listed.record.op.starts_with("recab.") { "this step" } else { "the download" };
        head.push_str(&format!(" {percent}% of {what}."));
    }
    head
}

/// [`head_words`] of a run as it is now.
pub(crate) fn run_head(listed: &ListedRun, facts: &Value) -> String {
    let (step, progress) = if listed.running { step_of(listed) } else { (None, None) };
    head_words(listed, facts, &step, &progress)
}

/// What `run_status` says of a run now.
pub(crate) fn run_words(id: &str) -> Out {
    run_view(id, None, Duration::ZERO, &|| false)
}

/// Whether a line is what Recipe says for a person at a terminal about a step
/// (`core/output/narration.rs` and `flow.rs` there). Its events say the same,
/// shorter, so an agent is spared it; the pages show it.
fn narration(line: &str) -> bool {
    const BEGIN: &[&str] = &[
        "Preparing recipe for ",
        "Recipe: /",
        "Extends base recipe: /",
        "Recipe flow: ",
        "No runtime dependency recipes declared",
        "No build-time dependency recipes declared",
        "Now working through the ",
        "Next, we [",
        "With sources in place, the package will [",
        "From here, the built output will [",
        "To leave things clean, we [",
        "Everything is ready, so this step will [",
        "A required operation reported an error, so the ",
        "Recipe packages are active in /",
        "  reason: ",
        "  action: ",
        "recipe: diagnostics: /",
        "recipe: managed worker started",
        "recipe: invocation ",
    ];
    const END: &[&str] = &[
        ": runs on the host (starts no program)",
        " step finished",
        " recipe step failed",
        " built",
    ];
    let one_word = |text: &str| !text.is_empty() && !text.contains(' ');
    BEGIN.iter().any(|begin| line.starts_with(begin))
        || line.strip_prefix("Building ").is_some_and(one_word)
        || line.strip_prefix("Cleaning up ").is_some_and(one_word)
        || (line.starts_with("The ") && line.contains(" step is ["))
        || (line.starts_with("The ") && line.contains(" step was done ["))
        || (line.starts_with("This recipe has no ") && line.contains(" step: ["))
        || END.iter().any(|end| line.strip_suffix(end).is_some_and(|rest| one_word(rest) || rest.contains(": ") && rest.split(' ').count() == 2))
}

/// One line of a run as words. Of a run of `recipes`, the events that only
/// count and what Recipe only says to a terminal are left out; of a command
/// everything is shown.
fn render_line(line: &OutputLine, recipes: bool) -> Option<(u64, String)> {
    match line {
        OutputLine::Text { n, text, .. } => {
            let text = clean::plain(text);
            (!(recipes && narration(&text))).then_some((*n, text))
        }
        OutputLine::Event { n, event, .. } if !recipes => Some((*n, event.to_string())),
        OutputLine::Event { n, event, .. } => match event["event"].as_str() {
            Some("step") if event["status"] == "skipped" => None,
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
            Some("not_connected") => Some((
                *n,
                format!(
                    "{} brings {}, which has no effect here: {}.",
                    text_of(event, "package"),
                    text_of(event, "path"),
                    text_of(event, "why")
                ),
            )),
            Some("shadows") => Some((
                *n,
                format!(
                    "{}'s '{}' now comes before {} on PATH.",
                    text_of(event, "package"),
                    text_of(event, "command"),
                    text_of(event, "hidden")
                ),
            )),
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
fn run_view(id: &str, after: Option<u64>, wait: Duration, cancelled: &dyn Fn() -> bool) -> Out {
    if !run::valid_run_id(id) {
        return Err(bad("That is not a run's number. `run_status` without `run` lists them."));
    }
    let (listed, shown, next, more) = match after {
        Some(after) => {
            let look = run::read(id, after + 1, wait, cancelled)?;
            let recipes = look.run.record.op.starts_with("recipe.");
            let shown: Vec<(u64, String)> = look.lines.iter().filter_map(|line| render_line(line, recipes)).collect();
            // What was read and not shown is read all the same.
            (look.run, shown, look.next.saturating_sub(1).max(after), look.more)
        }
        None => {
            // Wait for the end; then the newest lines.
            run::read(id, u64::MAX, wait, cancelled)?;
            // Its end first: behind an end every line can be read.
            let look = run::read(id, u64::MAX, Duration::ZERO, &|| false)?;
            let recipes = look.run.record.op.starts_with("recipe.");
            let mut newest: VecDeque<(u64, String)> = VecDeque::new();
            let mut last = 0;
            run::each_line(id, |line| {
                let (OutputLine::Event { n, .. } | OutputLine::Text { n, .. }) = &line;
                last = *n;
                if let Some(shown) = render_line(&line, recipes) {
                    newest.push_back(shown);
                    if newest.len() > 40 {
                        newest.pop_front();
                    }
                }
            })?;
            let mut shown = Vec::from(newest);
            let (mut room, mut first) = (LINES_MAX, shown.len());
            while first > 0 && shown[first - 1].1.len().min(LINE_SHOWN) < room {
                first -= 1;
                room -= shown[first].1.len().min(LINE_SHOWN) + 1;
            }
            (look.run, shown.split_off(first), last, false)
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
        if line.len() > LINE_SHOWN {
            let mut end = LINE_SHOWN;
            while !line.is_char_boundary(end) {
                end -= 1;
            }
            line.truncate(end);
            line.push('…');
        }
        if body.len() + line.len() > LINES_MAX {
            break;
        }
        body.push_str(&line);
        body.push('\n');
        taken.push((*n, line));
    }
    let cut = taken.len() < shown.len();
    let more = more || cut;
    // Everything up to `next` was shown or left out on purpose.
    let next = if cut { taken.last().map_or(after.unwrap_or(0), |(n, _)| *n) } else { next };
    // The lines themselves are in the words, marked as a stranger's; no page
    // reads them from here (a page follows a run with `run.read`), so they are
    // not sent a second time.
    facts["next"] = json!(next);
    facts["more"] = json!(more);
    let state = text_of(&facts, "state");
    let mut doc = Doc::new();
    doc.line(head_words(&listed, &facts, &step, &progress));
    if !body.is_empty() {
        let origin = if listed.record.op == "command.run" {
            "the output of the command"
        } else if listed.record.op.starts_with("recab.") {
            "recab's output for this run"
        } else {
            "Recipe's output for this run"
        };
        doc.quoted(origin, &body, LINES_MAX);
    }
    if state == "running" {
        doc.line(format!("Next: `run_status` with run=\"{id}\", after={next} and wait_secs=45 for news."));
    } else if more {
        doc.line(format!("More lines: `run_status` with run=\"{id}\" and after={next}."));
    }
    let mut errors = String::new();
    for outcome in facts["result"]["outcomes"].as_array().into_iter().flatten() {
        let name = word(&text_of(outcome, "name"), 80);
        let version = plain_word(&text_of(outcome, "version"), 40);
        let removed = listed.record.op.starts_with("recipe.remove");
        if outcome["ok"].as_bool() != Some(true) {
            doc.line(format!("{name}: {}", if state == "stopped" { "not done, the run was stopped." } else { "failed." }));
            let error = text_of(outcome, "error");
            // Often it is among the lines above already.
            if !error.is_empty() && !body.contains(error.trim()) {
                errors.push_str(&format!("{name}: {error}\n"));
            }
        } else if outcome["changed"].as_bool() == Some(false) {
            doc.line(format!("{name}: nothing to do{}.", if removed { ", it was not installed" } else { ", it was there already" }));
        } else {
            doc.line(format!("{name} {version}: done."));
        }
    }
    if !errors.is_empty() {
        doc.quoted("Recipe's errors", &errors, 2_000);
    }
    // What Recipe said of a program is not sent without its marks.
    for outcome in facts.pointer_mut("/result/outcomes").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(fields) = outcome.as_object_mut() {
            fields.remove("error");
        }
    }
    reply(doc, facts)
}

fn state_words(facts: &Value) -> String {
    match facts["state"].as_str() {
        Some("running") => "It is still running.".to_string(),
        Some("finished") => match facts["exit_code"].as_i64() {
            Some(code) => format!("It ended with exit code {code}."),
            None => "It finished.".to_string(),
        },
        Some("stopped") => "It was stopped.".to_string(),
        Some("failed") => match facts["exit_code"].as_i64() {
            Some(code) => format!("It ended with exit code {code}."),
            None => "It failed.".to_string(),
        },
        _ => sys(
            "It was cut off, for instance by a restart of the container, and nobody knows how far it got.",
            "It was cut off, for instance by a restart of the computer, and nobody knows how far it got.",
        )
        .to_string(),
    }
}

fn run_status(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "run_status", &["run", "after", "wait_secs"])?;
    let wait = Duration::from_secs(a.number("wait_secs", 0, 45)?.unwrap_or(0));
    match a.text("run")? {
        Some(id) => run_view(id, a.number("after", 0, u64::MAX / 2)?, wait, &|| caller.host.waits_for(id)),
        None => {
            let runs = run::list();
            let mut doc = Doc::new();
            let shown: Vec<&ListedRun> = runs.iter().take(20).collect();
            if shown.is_empty() {
                doc.line("There are no runs yet.");
            } else {
                doc.line(if shown.len() == 1 { "One run:".to_string() } else { format!("{} runs, the newest first:", shown.len()) });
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
    let a = args(arguments, "find_recipes", &takes(&["words", "category", "all", "after"]))?;
    let everyone = a.everyone()?;
    let words: Vec<String> = a
        .text("words")?
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let category = a.text("category")?.map(str::to_lowercase);
    let all = a.flag("all")?;
    let after = a.text("after")?;
    let list = catalog(caller, everyone)?;
    let wanted = |entry: &Value| {
            category.as_deref().is_none_or(|wanted| {
                entry["about"]["category"].as_str().is_some_and(|c| c.to_lowercase() == wanted)
            }) && {
            let haystack = format!(
                "{} {} {} {}",
                text_of(entry, "name"),
                text_of(entry, "description"),
                text_of(&entry["about"], "category"),
                texts_of(&entry["about"]["adds"], "programs").join(" ")
            )
            .to_lowercase();
            words.iter().all(|each| haystack.contains(each))
        }
    };
    let mut matched: Vec<&Value> = list["recipes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| (all || can_have(entry, everyone)) && wanted(entry))
        .collect();
    let found = matched.len();
    // Nothing to give: then those that were left out, each with the reason.
    let left_out = found == 0 && !all && !words.is_empty();
    if left_out {
        matched = list["recipes"].as_array().into_iter().flatten().filter(|entry| wanted(entry)).collect();
    }
    matched.sort_by_key(|entry| (text_of(entry, "name"), text_of(entry, "source")));
    if let Some(after) = after {
        matched.retain(|entry| text_of(entry, "name").as_str() > after);
    }
    let left = matched.len();
    // `after` is a name: the sources that share the last one stay on this page.
    let mut size = PAGE.min(left);
    while size > 0 && size < left && text_of(matched[size], "name") == text_of(matched[size - 1], "name") {
        size += 1;
    }
    let page: Vec<&Value> = matched.into_iter().take(size).collect();
    let mut categories: BTreeMap<String, usize> = BTreeMap::new();
    if words.is_empty() && category.is_none() && after.is_none() {
        for entry in list["recipes"].as_array().into_iter().flatten() {
            if all || can_have(entry, everyone) {
                *categories.entry(word(&text_of(&entry["about"], "category"), 40)).or_default() += 1;
            }
        }
    }
    let mut structured_list = Vec::new();
    let mut block = String::new();
    for entry in &page {
        let why_not = why_not_for(entry, everyone).or_else(|| (!everyone && system_part(entry)).then(|| SYSTEM_PART.to_string()));
        let installed = entry["state"].as_str() == Some("installed");
        let name = text_of(entry, "name");
        let source = text_of(entry, "source");
        let mut item = json!({
            "name": name, "version": text_of(entry, "version"), "description": word(&text_of(entry, "description"), 160),
            "category": text_of(&entry["about"], "category"), "installed": installed, "source": source,
        });
        block.push_str(&format!(
            "{}{} {}{} - {}",
            if source.is_empty() || source == "levitate" { String::new() } else { format!("{}:", word(&source, 60)) },
            word(&name, 80),
            word(&text_of(entry, "version"), 30),
            if installed { " [installed]" } else { "" },
            word(&text_of(entry, "description"), 160)
        ));
        if let Some(why) = &why_not {
            block.push_str(&format!(" (not for here: {})", word(why, 200)));
            item["why_not"] = json!(why);
        }
        block.push('\n');
        structured_list.push(item);
    }
    let mut doc = Doc::new();
    doc.line(format!(
        "{found} recipe{} {}{}.{}",
        if found == 1 { "" } else { "s" },
        match (all, found == 1) {
            (true, _) if words.is_empty() => "in all the sources added",
            (true, true) => "matches",
            (true, false) => "match",
            (false, _) if words.is_empty() => "in the sources added that can be installed here",
            (false, true) => "in the sources added that can be installed here matches",
            (false, false) => "in the sources added that can be installed here match",
        },
        if words.is_empty() { String::new() } else { format!(" \"{}\"", word(&words.join(" "), 80)) },
        if page.is_empty() || left_out { String::new() } else { format!(" Showing {}.", page.len()) }
    ));
    if left_out && !block.is_empty() {
        doc.line("These match, and cannot be installed here:");
    }
    if !block.is_empty() {
        doc.quoted("the descriptions of recipes", &block, 7_000);
    }
    // A search of one's own that finds nothing: the system may have it already.
    #[cfg(feature = "system")]
    if found == 0 && !everyone && !words.is_empty() {
        if let Ok(system) = catalog(caller, true) {
            let there: Vec<String> = system["recipes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|entry| entry["state"] == "installed" && wanted(entry))
                .take(10)
                .map(|entry| format!("{} {}", word(&text_of(entry, "name"), 80), word(&text_of(entry, "installed_version"), 40)))
                .collect();
            if !there.is_empty() {
                doc.quoted("Recipe, already installed for everyone", &there.join("\n"), 1_000);
            }
        }
    }
    if found == 0 && !words.is_empty() {
        doc.line(if everyone {
            "No recipe in the system's own sources matches. If it should be there, write it (skill `write-a-recipe`) and put it for everyone with `put_recipe`."
        } else {
            "No recipe in the added sources matches. Write one for it (skill `write-a-recipe`) and add its folder with `change_sources`."
        });
    } else if found == 0 {
        doc.line(if everyone {
            "The system's own sources have no recipes yet. Write one (skill `write-a-recipe`) and put it for everyone with `put_recipe`."
        } else {
            "The added sources have no recipes yet. Write one (skill `write-a-recipe`) and add its folder with `change_sources`."
        });
    }
    let mut structured = json!({"found": found, "recipes": structured_list});
    if left > page.len() {
        let last = text_of(page.last().copied().unwrap_or(&Value::Null), "name");
        doc.line(format!("{} more. Continue with `after`=\"{last}\", or add words to narrow it.", left - page.len()));
        structured["more"] = json!({"after": last, "left": left - page.len()});
    }
    if !categories.is_empty() {
        let shown: Vec<String> = categories.iter().take(20).map(|(name, count)| format!("{} ({count})", plain_word(name, 40))).collect();
        doc.line(format!("Categories, for `category`: {}.", shown.join(", ")));
    }
    let broken: Vec<String> = list["problems"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|problem| format!("{}: {}", text_of(problem, "path"), text_of(problem, "problem")))
        .collect();
    if !broken.is_empty() && after.is_none() {
        doc.line(format!("{} not be read:", if broken.len() == 1 { "One recipe file could" } else { "Some recipe files could" }));
        doc.quoted("Recipe", &broken.join("\n"), 1_000);
    }
    if !all && !(left_out && !page.is_empty()) {
        doc.line("`all` also lists the recipes that cannot be installed here, with the reason.");
    }
    doc.line(if everyone {
        "`read_recipe` says what a recipe may use. `install` with `for` `everyone` and one name puts it into the spare root."
    } else {
        "`read_recipe` says what a recipe may use. `install` asks the person, then installs."
    });
    reply(doc, structured)
}

fn read_recipe(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "read_recipe", &takes(&["name", "source", "text"]))?;
    let everyone = a.everyone()?;
    let name = a.need("name")?;
    let wanted = match a.text("source")? {
        Some(source) => format!("{source}:{name}"),
        None => name.to_string(),
    };
    let wanted = ops::qualified_name(&wanted).ok_or_else(|| bad("`name` or `source` is not a name Recipe takes."))?;
    let world = world_for(caller, everyone)?;
    let entry = world.pick(&wanted, None)?;
    let facts = facts_of(caller, &world, entry)?;
    // What is new compared with the installed version.
    let mut new_since: Option<Vec<String>> = None;
    if facts.installed_version.is_some() {
        let updates = read(caller, "recipe.updates", json!({"place": if everyone { "everyone" } else { "me" }})).unwrap_or(Value::Null);
        for update in updates["updates"].as_array().into_iter().flatten() {
            if update["name"].as_str() == Some(facts.name.as_str()) {
                new_since = update["changes"].as_array().map(|list| list.iter().map(change_words).collect());
            }
        }
    }
    let recipe_text = if a.flag("text")? {
        match read(caller, "recipe.read", if everyone { json!({"name": wanted, "place": "everyone"}) } else { json!({"name": wanted}) }) {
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
        "{} {}, {}. {}",
        word(&facts.name, 80),
        word(&facts.version, 40),
        facts.from,
        match &facts.installed_version {
            Some(version) if everyone => format!("Installed for everyone: {}.", word(version, 40)),
            Some(version) => format!("Installed here: {}.", word(version, 40)),
            None if everyone => "Not installed for everyone.".to_string(),
            None => "Not installed here.".to_string(),
        }
    ));
    if let Some(why) = &facts.why_not {
        doc.line(format!("It cannot run {}. Recipe says: {}", sys("in this container", "on this system"), sentence(why, 300)));
    }
    // What the recipe's author wrote, all of it between the marked lines.
    let mut written = String::new();
    let mut add = |title: &str, text: &str| {
        if !text.is_empty() {
            written.push_str(&format!("{title}{}\n", word(text, 1_500)));
        }
    };
    add("", &facts.description);
    add("", &facts.details);
    add("Category: ", &facts.category);
    add("Commands it adds: ", &facts.programs.join(", "));
    add("Stays after removing: ", &facts.keeps.join(", "));
    add("Homepage: ", &facts.homepage);
    add("Licence: ", &facts.license);
    if !written.is_empty() {
        doc.quoted(&format!("the recipe of {}", word(&facts.name, 60)), &written, 4_000);
    }
    doc.line("What its installation may use (it does not limit the program afterwards):");
    doc.line(format!(
        "- Network: {}.",
        if hosts.is_empty() { "none".to_string() } else { hosts.join(", ") }
    ));
    if !facts.needs.is_empty() {
        doc.line(format!("- Other recipes that run with it: {}.", facts.needs.iter().map(|need| word(need, 80)).collect::<Vec<_>>().join(", ")));
    }
    if let Some(max) = facts.download_max.filter(|max| *max > 0) {
        doc.line(format!("- Download: up to {}.", bytes_words(max)));
    }
    if let Some(memory) = facts.memory_mib {
        doc.line(format!("- Memory: up to {}.", bytes_words(memory * 1024 * 1024)));
    }
    if let Some(time) = facts.timeout_secs {
        doc.line(format!("- Time: up to {}.", seconds_words(time)));
    }
    doc.line(if facts.in_ginux && facts.any_address {
        "- It starts programs while it installs, in Ginux. These can reach any address, not only those above."
    } else if facts.in_ginux {
        "- It starts programs while it installs, in Ginux."
    } else { "- It starts no program while it installs." });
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
    doc.line(if facts.why_not.is_some() || facts.system_part {
        "It cannot be installed here. `find_recipes` lists the recipes in the added sources that can be installed here; a recipe you add yourself works the same way."
    } else if everyone && new_since.is_some() {
        "`update` with `for` `everyone` and this name updates it in the spare root."
    } else if everyone && facts.installed_version.is_some() {
        "It is installed for everyone and as new as its recipe."
    } else if everyone {
        "`install` with `for` `everyone` and this name puts it into the spare root."
    } else if new_since.is_some() {
        "`update` with this name updates it, after asking the person."
    } else if facts.installed_version.is_some() {
        "It is installed and as new as its recipe."
    } else {
        "`install` with this name installs it, after asking the person."
    });
    let mut structured = json!({
        "name": facts.name, "version": facts.version, "source": facts.source, "sha256": facts.sha256,
        "programs": facts.programs, "needs": facts.needs,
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
    // The text of the recipe and what its author says of it are in the words,
    // marked; they are not sent twice.
    reply(doc, structured)
}

fn installed(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "installed", &takes(&["upstream"]))?;
    let everyone = a.everyone()?;
    let place = if everyone { "everyone" } else { "me" };
    if everyone && a.flag("upstream")? {
        return Err(bad("`upstream` is only for your own software: `for` `everyone` does not take it."));
    }
    let list = read(caller, "recipe.installed", json!({"place": place}))?;
    let updates = read(caller, "recipe.updates", json!({"place": place})).unwrap_or(Value::Null);
    let upstream = if a.flag("upstream")? {
        Some(read(caller, "recipe.upstream", json!({}))?)
    } else {
        None
    };
    let mut asks: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // The system's list has no update beside a program, only this one has.
    let mut newer: BTreeMap<String, String> = BTreeMap::new();
    for update in updates["updates"].as_array().into_iter().flatten() {
        let name = text_of(update, "name");
        if let Some(to) = update["to"].as_str().filter(|_| everyone) {
            newer.insert(name.clone(), to.to_string());
        }
        if update["changes_known"].as_bool() == Some(false) {
            asks.insert(name, vec!["what is new is not known".to_string()]);
        } else if let Some(changes) = update["changes"].as_array().filter(|changes| !changes.is_empty()) {
            asks.insert(name, changes.iter().map(change_words).collect());
        }
    }
    let mut programs = Vec::new();
    let mut block = String::new();
    let packages = programs_in(&list, Root::Running)?;
    for package in packages.iter().take(60) {
        let name = text_of(package, "name");
        let mut item = json!({"name": name, "version": text_of(package, "version")});
        block.push_str(&format!("{} {}", word(&name, 80), word(&text_of(package, "version"), 40)));
        if package["part_of_system"].as_bool() == Some(true) {
            item["part_of_system"] = json!(true);
            block.push_str(" - part of the system, not removed");
        }
        if let Some(to) = package["update"]["to"].as_str().or_else(|| newer.get(&name).map(String::as_str)) {
            item["update"] = json!({"to": to});
            block.push_str(&format!(" - update to {}", word(to, 40)));
            if let Some(list) = asks.get(&name) {
                item["asks_more"] = json!(list);
                block.push_str(&format!(", asks for more: {}", word(&list.join("; "), 400)));
            }
        }
        if let Some(rows) = upstream.as_ref().and_then(|up| up["upstream"].as_array()) {
            if let Some(row) = rows.iter().find(|row| row["name"].as_str() == Some(name.as_str())) {
                if let Some(error) = row["error"].as_str() {
                    let error = word(error, 200);
                    block.push_str(&format!(" - upstream could not be asked: {error}"));
                    item["upstream_error"] = json!(error);
                } else if row["newer"].as_bool() == Some(true) {
                    let latest = text_of(row, "latest");
                    block.push_str(&format!(" - upstream has {}; update its recipe (edit the version and checksum, then `update`)", word(&latest, 40)));
                    item["newer_upstream"] = json!(latest);
                }
            }
        }
        block.push('\n');
        programs.push(item);
    }
    let mut doc = Doc::new();
    let waiting = programs.iter().filter(|item| item.get("update").is_some()).count();
    doc.line(format!(
        "{} program{} installed{}. {} {}.",
        packages.len(),
        if packages.len() == 1 { "" } else { "s" },
        if everyone { " for everyone" } else { "" },
        if waiting == 0 { "None".to_string() } else { waiting.to_string() },
        if waiting > 1 { "have updates" } else { "has an update" }
    ));
    if !block.is_empty() {
        doc.quoted("the recipes of the installed programs", &block, 6_000);
    }
    if packages.len() > 60 {
        doc.line(format!("{} more are not listed.", packages.len() - 60));
    }
    if waiting > 0 {
        doc.line(if everyone {
            "`update` with `for` `everyone` updates them in the spare root."
        } else {
            "`update` without names updates those that ask for nothing new."
        });
    }
    reply(doc, json!({"programs": programs}))
}

/// A moment as this computer's clock shows it, `YYYY-MM-DD HH:MM`.
fn date_words(seconds: u64) -> String {
    let mut text = [0u8; 32];
    let length = unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&(seconds as libc::time_t), &mut parts).is_null() {
            return format!("second {seconds}");
        }
        libc::strftime(text.as_mut_ptr().cast(), text.len(), c"%F %R".as_ptr(), &parts)
    };
    String::from_utf8_lossy(&text[..length]).into_owned()
}

fn history(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "history", &takes(&[]))?;
    let everyone = a.everyone()?;
    let answer = read(caller, "recipe.history", json!({"place": if everyone { "everyone" } else { "me" }}))?;
    let all = answer["history"].as_array().cloned().unwrap_or_default();
    let mut entries = Vec::new();
    let mut block = String::new();
    for entry in all.iter().take(30) {
        let at = entry["at"].as_u64().unwrap_or(0);
        let (what, package) = (text_of(entry, "what"), text_of(entry, "package"));
        let (from, to) = (text_of(entry, "from"), text_of(entry, "to"));
        let (source, root) = (text_of(entry, "source"), text_of(entry, "root"));
        let versions = match (from.is_empty(), to.is_empty()) {
            (false, false) => format!(" {} to {}", word(&from, 40), word(&to, 40)),
            (true, false) => format!(" {}", word(&to, 40)),
            (false, true) => format!(" {}", word(&from, 40)),
            (true, true) => String::new(),
        };
        block.push_str(&format!(
            "{} {}{}{}{}{}\n",
            date_words(at),
            word(&what, 40),
            if package.is_empty() { String::new() } else { format!(" {}", word(&package, 80)) },
            versions,
            if source.is_empty() { String::new() } else { format!(", from {}", word(&source, 60)) },
            if root.is_empty() { String::new() } else { format!(", into root {}", word(&root, 60)) },
        ));
        let mut item = json!({"at": at, "when": date_words(at), "what": what, "package": package, "from": from, "to": to, "source": source});
        if !root.is_empty() {
            item["root"] = json!(root);
        }
        entries.push(item);
    }
    let mut doc = Doc::new();
    if all.is_empty() {
        doc.line(if everyone {
            "No system change has been recorded yet."
        } else {
            "Nothing has been done to this account's software yet."
        });
    } else {
        doc.line(format!(
            "{} change{}{}, newest first{}.",
            entries.len(),
            if entries.len() == 1 { "" } else { "s" },
            if everyone { " to the system's software" } else { "" },
            if all.len() > entries.len() { format!(" ({} older ones are not listed)", all.len() - entries.len()) } else { String::new() }
        ));
        doc.quoted("the history of the installed programs", &block, 6_000);
    }
    reply(doc, json!({"entries": entries}))
}

#[cfg(not(feature = "system"))]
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
            doc.line(format!("{at} is a link. Links are not followed: ask for the place it leads to if you want it."));
            doc.quoted(&format!("where the link {at} leads"), &word(&text_of(&answer, "leads_to"), 300), 1_000);
        }
        _ => {
            doc.line(format!("{at} is a {}. It is not opened.", word(&text_of(&answer, "what"), 40)));
        }
    }
    // The file's text and where links lead are in the words, marked as a
    // stranger's; they are not sent a second time.
    let mut answer = answer;
    if let Some(fields) = answer.as_object_mut() {
        fields.remove("text");
        fields.remove("leads_to");
    }
    // `get_mut`: indexing would add the field to an answer without it.
    for entry in answer.get_mut("entries").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(fields) = entry.as_object_mut() {
            fields.remove("leads_to");
        }
    }
    reply(doc, answer)
}

#[cfg(not(feature = "system"))]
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
        doc.line(format!("- Left out: {}, because {}", word(&text_of(left, "name"), 80), word(&text_of(left, "why"), 300)));
    }
    for note in texts_of(&answer, "unproven") {
        doc.line(format!("- {}", word(&note, 400)));
    }
    reply(
        doc,
        json!({
            "build_command": answer["build_command"],
            "unproven": answer["unproven"], "left_out": answer["left_out"],
        }),
    )
}

/// What /work is here, and what to do when it is not a project folder that can
/// be written.
#[cfg(not(feature = "system"))]
fn work_words(folders: &Value) -> String {
    if !folders["work"].is_string() {
        return "There is no project folder: /work is not there, so commands start in the home. ".to_string();
    }
    let write = folders["work_write"].as_str();
    if folders["work_mounted"].as_bool() != Some(true) {
        let text = "There is no project folder: the person gave this container none. /work is a folder of the container itself, and ";
        let rest = if write == Some("yes") { "what is in it is gone when the container is replaced. " } else { "nothing can be written in it: write in the home. " };
        return format!("{text}{rest}");
    }
    let mut text = "Project folder: /work, a folder of the person's computer. ".to_string();
    if write == Some("read-only") {
        text.push_str("The person gave it read-only: nothing can be written in it. Write in the home instead. ");
    } else if write != Some("yes") {
        text.push_str(&format!("{} can read it and not write in it. Write in the home instead, or tell the person: with Podman without root, a container started with `--userns=keep-id:uid=1000,gid=1000` can write there. ", account_name()));
    }
    text
}

/// What Recipe holds on disk, in words and as it said it.
fn storage_words(caller: &Caller) -> Result<(Doc, Value), Stop> {
    let mut doc = Doc::new();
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
    Ok((doc, storage))
}

/// Where recipes come from, in words and as Recipe said it.
fn sources_words(caller: &Caller) -> Result<(Doc, Value), Stop> {
    let mut doc = Doc::new();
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
    Ok((doc, json!({"sources": world.sources})))
}

#[cfg(not(feature = "system"))]
fn container_tool(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "container", &["what"])?;
    let what = a.need("what")?;
    let mut doc = Doc::new();
    let mut structured;
    match what {
        "about" => {
            let about = read(caller, "container.about", json!({}))?;
            let (system, version) = (text_of(&about, "system"), text_of(&about, "version"));
            let version = if system.contains(&version) { String::new() } else { format!(" {}", word(&version, 40)) };
            doc.line(format!(
                "This is the container {}: {}{version}. Recipe and these tools work as {} (uid {}).",
                word(&text_of(&about, "name"), 60),
                word(&system, 80),
                word(&text_of(&about["account"], "name"), 40),
                about["account"]["uid"]
            ));
            let folders = &about["folders"];
            doc.line(format!(
                "Home: {}. {}Programs go to {}.{}",
                word(&text_of(folders, "home"), 200),
                work_words(folders),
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
            let (words, found) = storage_words(caller)?;
            doc = words;
            structured = found;
        }
        "sources" => {
            let (words, found) = sources_words(caller)?;
            doc = words;
            structured = found;
        }
        "processes" => {
            let processes = read(caller, "container.processes", json!({}))?;
            doc.line(format!("{} processes run in this container.", processes["count"]));
            let mut block = String::new();
            for process in processes["processes"].as_array().into_iter().flatten() {
                block.push_str(&format!(
                    "{} {} {} {}\n",
                    process["pid"],
                    word(&text_of(process, "user"), 30),
                    text_of(process, "state"),
                    word(&text_of(process, "command"), 200)
                ));
            }
            doc.quoted("the command lines of the processes", &block, 8_000);
            let listed = processes["processes"].as_array().map_or(0, Vec::len) as u64;
            let older = processes["count"].as_u64().unwrap_or(0).saturating_sub(listed);
            if older > 0 {
                doc.line(format!("The newest are first; {older} older ones are not listed."));
            }
            let mut processes = processes;
            for each in processes["runs"].as_array().into_iter().flatten() {
                doc.line(format!("Run under way: {} ({}).", text_of(each, "run"), word(&text_of(each, "title"), 80)));
            }
            // The command lines are in the words, marked.
            for process in processes.get_mut("processes").and_then(Value::as_array_mut).into_iter().flatten() {
                if let Some(fields) = process.as_object_mut() {
                    fields.remove("command");
                }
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
    let a = args(arguments, "show", if cfg!(feature = "system") { &["page", "name", "run"] } else { &["page", "name", "run", "path"] })?;
    let page = a.need("page")?;
    if !SHOWN.contains(&page) {
        return Err(bad(format!("`page` is one of: {}.", SHOWN.join(", "))));
    }
    let inner = match page {
        #[cfg(not(feature = "system"))]
        "overview" => {
            let about = container_tool(&json!({"what": "about"}), caller)?;
            let list = installed(&json!({}), caller)?;
            format!("{}\n{}", about.text, list.text.lines().next().unwrap_or(""))
        }
        #[cfg(feature = "system")]
        "overview" => {
            let about = system::system(&json!({}), caller)?;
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
            run_words(run)?.text
        }
        "storage" => storage_words(caller)?.0.finish(),
        "sources" => sources_words(caller)?.0.finish(),
        #[cfg(not(feature = "system"))]
        "files" => read_file(&json!({"path": a.text("path")?.unwrap_or("~")}), caller)?.text,
        #[cfg(not(feature = "system"))]
        "processes" => container_tool(&json!({"what": "processes"}), caller)?.text,
        #[cfg(not(feature = "system"))]
        _ => containerfile(&json!({}), caller)?.text,
        #[cfg(feature = "system")]
        _ => return Err(bad("That page does not exist.")),
    };
    let summary = clean::clean(&inner, 2_500);
    let mut doc = Doc::new();
    doc.line(format!("The page {page} is open for the person, beside the chat or in it. In words it says:"));
    doc.line(&summary);
    reply(
        doc,
        json!({"page": page, NAME_KEY: mcp::system(), "summary": summary}),
    )
}

// ------------------------------------------------------------- for the pages

fn page_args(arguments: &Value, tool: &str) -> Result<(String, Value), Stop> {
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
        images: Vec::new(),
    })
}

fn page_read(arguments: &Value, caller: &Caller) -> Out {
    let (name, inner) = page_args(arguments, "page_read")?;
    match name.as_str() {
        "hello" => page_answer(json!({
            "shell": "mcp",
            "places": ["me"],
            NAME_KEY: mcp::system(),
            "program": caller.surface.program,
            "version": caller.surface.version,
            "strict": caller.options.strict,
            "host_asks": caller.host.leaves_asking(),
        })),
        "runs.list" => {
            let runs = run::list();
            // One that still goes says how far it is.
            let shown: Vec<Value> = runs
                .iter()
                .take(50)
                .map(|listed| {
                    let mut facts = json!(listed);
                    if listed.running {
                        let (step, progress) = step_of(listed);
                        facts["step"] = json!(step);
                        facts["progress"] = progress.map_or(Value::Null, |progress| progress["percent"].clone());
                    }
                    facts
                })
                .collect();
            page_answer(json!({"runs": shown}))
        }
        "run.read" => {
            let a = args(&inner, "run.read", &["run", "after", "wait_secs"])?;
            let id = a.need("run")?;
            // As in `run_status`: the last line that was seen.
            let after = a.number("after", 0, u64::MAX / 2)?.unwrap_or(0);
            let wait = Duration::from_secs(a.number("wait_secs", 0, 25)?.unwrap_or(0));
            let look = run::read(id, after + 1, wait, &|| caller.host.waits_for(id))?;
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
            images: Vec::new(),
        });
    }
    let started = go(caller, "page_change", &plan, None)?;
    match started.run {
        Some(run) => Ok(Reply {
            text: format!("Started run {run}."),
            structured: json!({"run": run}),
            images: Vec::new(),
        }),
        None => Ok(Reply {
            text: "Done.".to_string(),
            structured: started.answer.unwrap_or_else(|| json!({})),
            images: Vec::new(),
        }),
    }
}
