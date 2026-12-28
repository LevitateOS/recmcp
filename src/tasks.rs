//! The extension `io.modelcontextprotocol/tasks`: a run as the protocol's own
//! kind of work that goes on. A host that declares it gets a task where others
//! get the number of a run, asks for it here, and is given the end.
//!
//! The run is what there is, and a task is another view of it: the task's name
//! is the run's number, and everything said of it is read from the run's
//! folder. So a task is found again after this program was started anew, also
//! one that root's helper started, and `run_status` and `stop_run` mean the
//! same thing by the same number. A call starts one run at most (`install` with
//! ten names is one run of Recipe), so it has one task.
//!
//! Nobody is asked inside a task: the question comes first, as the answer to
//! the call, and only the yes starts a run.

use crate::ask::Stop;
use crate::mcp;
use crate::run;
use crate::tools;
use crate::wire::ListedRun;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

/// The extension's name, as both sides declare it.
pub(crate) const KEY: &str = "io.modelcontextprotocol/tasks";

/// How long a host is asked to wait between two looks.
const LOOK_EVERY_MILLIS: u64 = 3_000;
/// How many answers are kept for their tasks: as many as there are runs.
const KEPT: usize = 50;
/// How long the words of a state may be.
const LONGEST_WORDS: usize = 1_000;

/// What the calls said that became tasks of this connection: which programs,
/// who confirmed it, what was left out. The end of the task says it again. A
/// task of an earlier connection has the run's own record and no more.
#[derive(Default)]
pub(crate) struct Begun(Mutex<BTreeMap<String, (String, Value)>>);

/// The answer to a call whose run goes on: a task in place of `answer`. None
/// where that number is no run of this account's.
pub(crate) fn instead(begun: &Begun, id: &str, answer: &Value) -> Option<Value> {
    let (listed, changed) = run::mine(id)?;
    let structured = &answer["structuredContent"];
    // The answer of `run_command` is a look at the run, and the end is another.
    let words = if structured.get("next").is_some() {
        String::new()
    } else {
        let text = answer["content"][0]["text"].as_str().unwrap_or_default();
        text.lines()
            .filter(|line| !line.starts_with(tools::FOLLOWED))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut task = view(&listed, changed);
    task["resultType"] = json!("task");
    // The run may have ended since. The host asks in any case, and hears it.
    task["status"] = json!("working");
    task["pollIntervalMs"] = json!(LOOK_EVERY_MILLIS);
    if !words.is_empty() {
        task["statusMessage"] = json!(crate::clean::clean(&words, LONGEST_WORDS));
    }
    let mut kept = begun.0.lock().unwrap_or_else(PoisonError::into_inner);
    // A run's number begins with the second it started in: the first is the
    // oldest.
    while kept.len() >= KEPT {
        kept.pop_first();
    }
    kept.insert(id.to_string(), (words, structured.clone()));
    Some(task)
}

/// `tasks/get`: the task as it is now, with its end once there is one. None
/// where there is no such task, or it is another account's.
pub(crate) fn get(begun: &Begun, id: &str) -> Option<Value> {
    let (listed, changed) = run::mine(id)?;
    let mut task = view(&listed, changed);
    if task["status"] != "completed" {
        return Some(task);
    }
    let kept = {
        let kept = begun.0.lock().unwrap_or_else(PoisonError::into_inner);
        kept.get(id).cloned()
    };
    let (words, mut fields) = match kept {
        Some((words, Value::Object(fields))) => (words, fields),
        _ => (String::new(), Map::new()),
    };
    let well =
        tools::run_facts(&listed)["state"] == "finished" || listed.record.op == "command.run";
    // What `run_status` says, and before it what the call said.
    let mut end = match tools::run_words(id) {
        Ok(end) => end,
        Err(Stop::Failed(failure)) => tools::Reply {
            text: failure.text,
            structured: json!({ "run": id }),
            images: Vec::new(),
        },
        Err(_) => return None,
    };
    if !words.is_empty() {
        end.text = format!("{words}\n{}", end.text);
    }
    if let Value::Object(said) = std::mem::take(&mut end.structured) {
        fields.extend(said);
    }
    // `install`, `update`, `remove` and `prepare_root` name their run in a list.
    fields.insert("runs".to_string(), json!([id]));
    end.structured = Value::Object(fields);
    let mut result = mcp::for_agent(end);
    result["isError"] = json!(!well);
    result["resultType"] = json!("complete");
    task["result"] = result;
    Some(task)
}

/// `tasks/cancel`: ask the run to stop. False where there is no such task. A
/// run that cannot be stopped, or that this account may no longer stop, goes
/// on, and the task says so: the protocol only wants to know that it was heard.
pub(crate) fn cancel(id: &str) -> bool {
    if run::mine(id).is_none() {
        return false;
    }
    let _ = run::stop(id);
    true
}

/// `tasks/update` brings answers to questions, and a task of ours never has
/// one open: there is nothing to do but to know the task.
pub(crate) fn known(id: &str) -> bool {
    run::mine(id).is_some()
}

/// The fields every form of a task has.
fn view(listed: &ListedRun, changed: u64) -> Value {
    let facts = tools::run_facts(listed);
    let state = facts["state"].as_str().unwrap_or_default();
    let mut task = json!({
        "taskId": listed.record.id,
        "status": match state {
            "running" => "working",
            "stopped" => "cancelled",
            // Also a run that failed: that is a tool's answer, and `failed` is
            // for a call that could not be carried out at all.
            _ => "completed",
        },
        "statusMessage": crate::clean::clean(&tools::run_head(listed, &facts), LONGEST_WORDS),
        "createdAt": run::utc(listed.record.started),
        "lastUpdatedAt": run::utc(changed.max(listed.record.started)),
        // The newest runs are kept, however old they are.
        "ttlMs": null,
    });
    if listed.running {
        task["pollIntervalMs"] = json!(LOOK_EVERY_MILLIS);
    }
    task
}
