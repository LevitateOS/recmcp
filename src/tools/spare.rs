//! What the spare root holds and what became of it, in the words every tool
//! uses. Behind the feature `system`.
//!
//! recab records what was written there, and forgets at the next start that it
//! was tried. The system's log knows, and it is asked as the event
//! `root_fell_back` asks it, so a root that went back is told of everywhere or
//! nowhere. Where the log does not say, that is said.

use super::{context, plain_word, text_of, Caller};
use crate::events::{tried, Tried};
use serde_json::Value;

/// How a root that went back is told, so that the log says the rest.
pub(super) struct WentBack {
    pub(super) told: String,
    pub(super) at: String,
}

pub(super) struct Spare {
    root: String,
    running: String,
    what: String,
    update: bool,
    tried: Tried,
}

impl Spare {
    /// From what `recab status` says.
    pub(super) fn read(caller: &Caller, status: &Value) -> Spare {
        let root = plain_word(&text_of(status, "other"), 20);
        let holds = text_of(status, "other_holds");
        let written = status["other_recorded"].as_str().and_then(super::rfc3339);
        Spare {
            what: match (holds.as_str(), status["other_serial"].as_u64()) {
                ("update", Some(serial)) if serial > 0 => {
                    format!("an update (release serial {serial})")
                }
                ("update", _) => "an update".to_string(),
                ("copy", _) => "a copy of the running system".to_string(),
                ("previous", _) => "the previous system".to_string(),
                _ => String::new(),
            },
            update: holds == "update",
            tried: tried(&context(caller), &root, written),
            running: plain_word(&text_of(status, "booted"), 20),
            root,
        }
    }

    /// What was written there, without what became of it.
    pub(super) fn what(&self) -> &str {
        if self.what.is_empty() {
            "what it held then"
        } else {
            &self.what
        }
    }

    /// What it holds, to stand behind "holds". None when recab does not say.
    pub(super) fn holds(&self) -> Option<String> {
        let what = match (self.what.is_empty(), &self.tried) {
            (true, Tried::WentBack(_)) => "a system",
            (true, _) => return None,
            (false, _) => &self.what,
        };
        Some(match &self.tried {
            Tried::WentBack(facts) => {
                format!(
                    "{what} that did not start well at {}",
                    text_of(facts, "found_at")
                )
            }
            Tried::Started => format!("{what} that was started before and not kept"),
            Tried::No if self.update => format!("{what} that has not run yet"),
            Tried::Unknown if self.update => {
                format!("{what}, and the log does not say whether it ran before")
            }
            _ => what.to_string(),
        })
    }

    /// What happened when it was started, when recab went back from it and
    /// nothing was written there since.
    pub(super) fn went_back(&self) -> Option<WentBack> {
        let Tried::WentBack(facts) = &self.tried else {
            return None;
        };
        let why = if facts["how"] == "restarted" {
            "its start did not finish".to_string()
        } else {
            "a service failed there that had worked on the other root".to_string()
        };
        let at = text_of(facts, "found_at");
        Some(WentBack {
            told: format!(
                "Root {} was started and did not start well, at {at}: {why}. The computer went back, and root {} runs now.",
                self.root, self.running
            ),
            at,
        })
    }
}
