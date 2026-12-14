//! The tools: what the agent and the pages may call, and what each answers.

use crate::ask::Stop;
use crate::mcp::{Host, Options};
use crate::wire::{By, Failure, FailureKind};
use crate::Surface;
use serde_json::Value;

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

/// Every tool, in the order the host is told. None yet (brief 6).
pub static TOOLS: &[Tool] = &[];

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
