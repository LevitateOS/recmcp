//! `notifications/progress`: how far the run is that a call waits for, told to
//! a host that asked with a progress token.
//!
//! Only what Recipe and recab themselves say is told: a step that began or
//! ended, and how much of a download is there. A command line of the agent's
//! says neither, so a wait for one is silent. It is told by the call's own
//! thread, so nothing comes after the call's answer.

use crate::run;
use crate::tools::Step;
use crate::wire::OutputLine;
use serde_json::{json, Value};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The shortest time between two looks, and so between two messages.
const PACE: Duration = Duration::from_secs(1);

pub(crate) struct Progress {
    token: Value,
    told: Mutex<Told>,
}

struct Told {
    looked: Option<Instant>,
    /// The line of the run to read next, and what the lines before it said.
    from: u64,
    /// Where in the output that line begins, or before it.
    offset: u64,
    step: Step,
    words: String,
    done: f64,
}

impl Progress {
    /// What the request says, when it asked for progress at all.
    pub(crate) fn asked(meta: Option<&Value>) -> Option<Progress> {
        let token = meta?.get("progressToken")?;
        (token.is_string() || token.is_i64() || token.is_u64()).then(|| Progress {
            token: token.clone(),
            told: Mutex::new(Told {
                looked: None,
                from: 1,
                offset: 0,
                step: Step::default(),
                words: String::new(),
                done: 0.0,
            }),
        })
    }

    /// Look at the run a call waits for. The parameters of the message, when
    /// the run came further since the last one.
    pub(crate) fn look(&self, id: &str) -> Option<Value> {
        let mut told = self.told.lock().unwrap_or_else(PoisonError::into_inner);
        if told.looked.is_some_and(|at| at.elapsed() < PACE) {
            return None;
        }
        told.looked = Some(Instant::now());
        loop {
            let from = told.from;
            let look = run::read_on(id, &mut told.offset, from, Duration::ZERO, &|| false).ok()?;
            for line in &look.lines {
                if let OutputLine::Event { event, .. } = line {
                    told.step.hear(&look.run.record.op, event);
                }
            }
            told.from = look.next;
            if !look.more {
                break;
            }
        }
        let words = told.step.words()?;
        if words == told.words {
            return None;
        }
        // recab counts its steps. Recipe does not know how many there will be,
        // so there the lines of its run are counted, with no total.
        let (done, total) = match told.step.of {
            Some((n, of)) => {
                let part = told.step.percent().unwrap_or(0) as f64 / 100.0;
                (n.saturating_sub(1) as f64 + part, Some(of))
            }
            None => ((told.from - 1) as f64, None),
        };
        // It may only ever grow.
        if done <= told.done {
            return None;
        }
        told.done = done;
        told.words.clone_from(&words);
        let mut said = json!({ "progressToken": self.token, "progress": done, "message": words });
        if let Some(total) = total {
            said["total"] = json!(total);
        }
        Some(said)
    }
}
