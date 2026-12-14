//! The question before a change, and the only way to one.
//!
//! [`need`] gives an [`Allowed`], and nothing outside this file can make one:
//! its fields are private. [`crate::run::start`] takes nothing else. So a tool
//! that forgets to ask does not compile.

use crate::ops::{Op, Prepared};
use crate::run;
use crate::tools::Caller;
use crate::wire::{Failure, FailureKind, NewRun, RunTask};
use serde::Serialize;
use serde_json::Value;

/// What the person is asked, built from checked facts only.
#[derive(Debug, Clone)]
pub struct Question {
    /// The whole question, at most 2 KB.
    pub text: String,
    /// The two choices, as `Install` and `Do not install`.
    pub yes: String,
    pub no: String,
}

/// What a yes is for: this change and no other.
#[derive(Debug, Clone)]
pub struct Binding {
    pub tool: &'static str,
    pub op: &'static Op,
    pub args: Value,
    /// Each recipe that would run, with the `sha256` of the text the question
    /// was made from. They are read again right before the start, and Recipe
    /// is given them ([`crate::ops::Context::digests`]).
    pub digests: Vec<(String, String)>,
}

/// Who said yes, as `confirmed_by` says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfirmedBy {
    /// The person, in answer to the question.
    Person,
    /// The host cannot show a question: its own approval was the only check.
    Host,
    /// This change needs no question.
    Nobody,
}

/// A change that may happen, once.
pub struct Allowed {
    prepared: Prepared,
    confirmed_by: ConfirmedBy,
}

/// What became of an [`Allowed`].
pub enum Done {
    /// It goes on as a run.
    Run(NewRun),
    /// It is done, and this is the answer.
    Answer(Value),
}

impl Allowed {
    pub fn confirmed_by(&self) -> ConfirmedBy {
        self.confirmed_by
    }

    /// Do it: start its run, or carry it out here.
    pub fn carry_out(self) -> Result<Done, Failure> {
        match self.prepared {
            Prepared::Run(_) => run::start(self).map(Done::Run),
            Prepared::Read(read) => read.read().map(Done::Answer),
        }
    }

    /// The task of its run.
    pub(crate) fn into_task(self) -> Result<RunTask, Failure> {
        match self.prepared {
            Prepared::Run(task) => Ok(task),
            Prepared::Read(_) => Err(Failure::new(
                FailureKind::Failed,
                "This change is not a run.",
            )),
        }
    }
}

/// Why a tool ends without its answer. `?` passes it on to `mcp.rs`.
pub enum Stop {
    /// It failed, or was refused: `isError`.
    Failed(Failure),
    /// The person said no. That is an ordinary answer, in these words.
    No(String),
    /// The host must ask first: the `input_required` answer, made here.
    Asking(Value),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Stop::Failed(failure)
    }
}

/// Ask, if this change needs it, and allow it if the answer is yes. Which
/// changes need a question is decided here and not by the tool: without a
/// `question` a change that needs one is refused.
pub fn need(
    _question: Option<Question>,
    binding: Binding,
    _caller: &Caller,
) -> Result<Allowed, Stop> {
    Err(Stop::Failed(Failure::new(
        FailureKind::Failed,
        format!(
            "Nothing was changed: the question before `{}` is not built yet (brief 3).",
            binding.op.name
        ),
    )))
}
