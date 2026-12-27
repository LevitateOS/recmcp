//! What every program built on this library says in the same words: why an ask
//! did not answer, the task of a run, and the files a run leaves.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;

/// Why an ask did not answer as asked. `text` is the command's own words
/// whenever it has any.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Failure {
    pub kind: FailureKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
}

impl Failure {
    pub fn new(kind: FailureKind, text: impl Into<String>) -> Self {
        Failure {
            kind,
            text: text.into(),
            command: None,
            code: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailureKind {
    /// The password was wrong.
    BadPassword,
    /// The system refused the account.
    NotAllowed,
    /// It needs administrator access, which is not on or cannot be had here.
    NeedsAdmin,
    /// Only the person's agent can ask for it: this host shows no question
    /// when a page asks.
    AskAgent,
    /// The command refused the request in its own words (exit 21).
    Refused,
    /// The command failed.
    Failed,
    /// The request itself was wrong.
    BadRequest,
    /// The run or terminal is no longer there.
    Gone,
}

// --------------------------------------------------------------------- a run

/// The task `PROGRAM run` reads as one JSON line on its standard input.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunTask {
    /// The operation that started it, for `run.json`.
    pub op: String,
    /// The checked arguments of that operation, for `run.json`.
    #[serde(default)]
    pub args: Value,
    /// What the pages call it.
    pub title: String,
    /// The command, program first.
    pub command: Vec<String>,
    /// Where the command writes its events.
    pub events: EventSink,
    /// Whether Stop can reach it.
    pub stoppable: bool,
    /// Who asked for it.
    pub by: By,
    /// Set for a command line of the person's agent: it is no command of the
    /// table, so it starts and stops in its own way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<Shell>,
    /// Who said yes to it, where somebody was asked: `person` or `host`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_by: Option<String>,
}

/// How a command line (`sh -c …`) runs: in a process group of its own, which
/// Stop ends with SIGTERM and, five seconds later, SIGKILL.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Shell {
    /// Where it starts.
    pub folder: PathBuf,
    /// What it reads on standard input; without it there is nothing to read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input: Option<String>,
}

/// Who asked for a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum By {
    /// The agent, with a tool.
    Agent,
    /// The person, on a page the host shows.
    Page,
    /// The person, in a browser they signed in with.
    Browser,
}

/// Where a command writes its events: `recipe` on standard error, others on
/// standard output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EventSink {
    Stderr,
    Stdout,
}

/// The answer to starting a run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewRun {
    pub run: String,
}

/// `run.json`, locked while the run lives.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    pub op: String,
    #[serde(default)]
    pub args: Value,
    pub title: String,
    /// The command for showing, as one line.
    pub command: String,
    pub user: String,
    /// Unix seconds.
    pub started: u64,
    pub stoppable: bool,
    pub by: By,
    /// As [`RunTask::confirmed_by`] had it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_by: Option<String>,
    /// The level of the grant it ran under, where root's helper started it.
    /// Text and no [`crate::grant::Level`]: both roots read these files, and
    /// the older program in one of them may not know every level.
    #[cfg(feature = "system")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
}

impl RunRecord {
    /// Whether root's helper started it for an agent. Only root writes there.
    pub fn by_helper(&self) -> bool {
        #[cfg(feature = "system")]
        return self.level.is_some();
        #[cfg(not(feature = "system"))]
        false
    }
}

/// One entry of `runs.list`: the run's `run.json`, with its end when there is
/// one. Neither `end` nor `running` means it was cut off.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListedRun {
    #[serde(flatten)]
    pub record: RunRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<RunEnd>,
    /// Its lock is held.
    pub running: bool,
}

/// One line of `output.jsonl`: a JSON event, or anything else the command said.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum OutputLine {
    Event { n: u64, at: u64, event: Value },
    Text { n: u64, at: u64, text: String },
}

/// `end.json`: how the run ended and what the command answered.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunEnd {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<i32>,
    /// The signal that ended it. When nobody asked it to stop, `code` is set
    /// too, to 128 and the signal, as a shell gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// Unix seconds.
    pub ended: u64,
    /// The result the command printed, when it printed one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<Value>,
}
