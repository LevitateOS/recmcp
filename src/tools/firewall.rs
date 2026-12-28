//! The firewall: `firewall_state`, `firewall_check` and `firewall_change`. Each
//! runs `recfirewall ... --json` and passes on what it answers, the errors too.
//! Nothing about the firewall is decided here. Behind the feature `system`.

use super::change::{ask_and_do, may};
use super::{
    args, confirmed_name, confirmed_words, read, reply, sentence, word, Caller, Doc, Out, Reply,
    Stop,
};
use crate::grant::{self, Level, Standing};
use crate::{helper, mcp};
use serde_json::{json, Map, Value};

/// How many entries of the lists that other devices and programs fill are
/// passed on, so that an answer stays one an agent can read.
const MOST: [(&str, usize); 2] = [("refused_lately", 40), ("listening_but_closed", 60)];

/// The arguments that were given, as the operation takes them: what is missing
/// or wrong is recfirewall's to say.
fn given(arguments: &Value, names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .filter_map(|name| {
            arguments
                .get(name)
                .filter(|value| !value.is_null())
                .map(|value| (name.to_string(), value.clone()))
        })
        .collect()
}

/// `recfirewall state`. Without root it cannot see the rules in force; where the
/// grant covers the firewall, root's helper looks.
pub(super) fn state(caller: &Caller, standing: &Standing) -> Result<Value, Stop> {
    let own = read(caller, "firewall.read", json!({}))?;
    if own["active"] == "unknown" && standing.level >= Level::Change {
        return Ok(helper::read("firewall.read").unwrap_or(own));
    }
    Ok(own)
}

pub(super) fn firewall_state(arguments: &Value, caller: &Caller) -> Out {
    args(arguments, "firewall_state", &[])?;
    let standing = grant::standing();
    let answer = state(caller, &standing)?;
    let unseen = answer["active"] == "unknown" && standing.level < Level::Change;
    answered(
        answer,
        unseen.then(|| {
            grant::naming_this("With the level `change` (`sudo recmcp allow change`) root's helper looks at what this account cannot.")
        }),
    )
}

pub(super) fn firewall_check(arguments: &Value, caller: &Caller) -> Out {
    args(arguments, "firewall_check", &["port", "from"])?;
    let asked = Value::Object(given(arguments, &["port", "from"]));
    let own = read(caller, "firewall.check", asked.clone())?;
    // What was refused, and the other programs' rules, take root to see.
    let answer = if own.get("error").is_none()
        && own["refused_lately"].is_null()
        && grant::standing().level >= Level::Change
    {
        helper::read_with("firewall.check", asked).unwrap_or(own)
    } else {
        own
    };
    answered(answer, None)
}

pub(super) fn firewall_change(arguments: &Value, caller: &Caller) -> Out {
    let a = args(
        arguments,
        "firewall_change",
        &["action", "port", "from", "why", "preview"],
    )?;
    let preview = a.flag("preview")?;
    let change = Value::Object(given(arguments, &["action", "port", "from", "why"]));
    // Also what says what is wrong with the change, before the grant is looked
    // at and before anybody is asked.
    let would = read(caller, "firewall.preview", change.clone())?;
    if preview || would.get("error").is_some() {
        return answered(would, None);
    }
    let plan = may(caller, "firewall.change", change.clone())?;
    let open = change["action"] == "open";
    let mut told = format!(
        "{} a port in the firewall of {}:\n{}",
        if open { "Open" } else { "Close" },
        mcp::system(),
        word(would["message"].as_str().unwrap_or_default(), 900)
    );
    if let Some(why) = change["why"].as_str() {
        told.push_str(&format!("\nWhat it is for: {}", word(why, 200)));
    }
    let (mut answer, confirmed) = ask_and_do(
        caller,
        "firewall_change",
        plan,
        told,
        if open { "Open it" } else { "Close it" },
        if open {
            "Do not open it"
        } else {
            "Do not close it"
        },
    )?;
    if answer.get("error").is_some() {
        return answered(answer, None);
    }
    answer["confirmed_by"] = json!(confirmed_name(confirmed));
    answered(answer, Some(confirmed_words(confirmed).to_string()))
}

/// recfirewall's answer in words and as it is. An error of its own is an
/// error of the tool, with its `next`.
fn answered(mut answer: Value, after: Option<String>) -> Out {
    let mut left = Vec::new();
    for (key, most) in MOST {
        if let Some(list) = answer.get_mut(key).and_then(Value::as_array_mut) {
            if list.len() > most {
                left.push(format!(
                    "{} more in `{key}` are left out.",
                    list.len() - most
                ));
                list.truncate(most);
            }
        }
    }
    let failed = answer.get("error").is_some();
    let mut doc = Doc::new();
    for line in words(&answer) {
        doc.line(line);
    }
    for line in left.into_iter().chain(after) {
        doc.line(line);
    }
    let Reply {
        text,
        structured,
        images,
    } = reply(doc, answer)?;
    if failed {
        Err(Stop::Answered(Box::new(Reply {
            text,
            structured,
            images,
        })))
    } else {
        Ok(Reply {
            text,
            structured,
            images,
        })
    }
}

/// A string of the answer for a line. Reasons and programs' names are other
/// people's words.
fn part(value: &Value, key: &str) -> String {
    word(value[key].as_str().unwrap_or_default(), 300)
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or_default()
}

/// `from`: a word, or addresses.
fn from_words(from: &Value) -> String {
    match from {
        Value::Array(each) => each
            .iter()
            .filter_map(Value::as_str)
            .map(|address| word(address, 60))
            .collect::<Vec<_>>()
            .join(", "),
        one => word(one.as_str().unwrap_or_default(), 60),
    }
}

fn opening(each: &Value) -> String {
    let mut line = format!(
        "- {}, from {}: {}",
        part(each, "port"),
        from_words(&each["from"]),
        part(each, "why")
    );
    match each.get("listening") {
        Some(Value::Null) => line.push_str(" (nothing listens)"),
        // Without root's look, who owns the port is not told.
        Some(Value::String(name)) if name == "unknown" => line.push_str(" (a program listens)"),
        Some(_) => line.push_str(&format!(" ({} listens)", part(each, "listening"))),
        None => {}
    }
    line
}

/// What to do next, as recfirewall says it.
fn next_words(next: &[Value], lines: &mut Vec<String>) {
    if next.is_empty() {
        return;
    }
    lines.push("Next:".to_string());
    for step in next {
        let mut line = format!("- {}", word(step["say"].as_str().unwrap_or_default(), 500));
        if let Some(tool) = step["call"]["tool"].as_str() {
            line.push_str(&format!(
                " Call: {} {}",
                word(tool, 40),
                word(&step["call"]["arguments"].to_string(), 400)
            ));
        }
        if step["command"].is_string() {
            line.push_str(&format!(" Command: `{}`", part(step, "command")));
        }
        lines.push(line);
    }
}

fn words(answer: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    let error = &answer["error"];
    if error.is_object() {
        lines.push(word(error["message"].as_str().unwrap_or_default(), 1000));
        next_words(list(error, "next"), &mut lines);
        return lines;
    }
    lines.push(word(answer["message"].as_str().unwrap_or_default(), 2000));
    if let Some(cause) = answer["cause"].as_str() {
        lines.push(format!("Cause: {}.", word(cause, 40)));
    }
    if answer["reason"].is_string() {
        lines.push(format!("Why not `matches`: {}", part(answer, "reason")));
    }
    if let Some(mistake) = answer["file_mistake"]["message"].as_str() {
        lines.push(format!("The file: {}", sentence(mistake, 300)));
    }
    for (key, title) in [("open", "Open:"), ("after", "The openings after it:")] {
        if !list(answer, key).is_empty() {
            lines.push(title.to_string());
            lines.extend(list(answer, key).iter().map(opening));
        }
    }
    if !list(answer, "listening_but_closed").is_empty() {
        lines.push("Listening, but closed to the network:".to_string());
        for each in list(answer, "listening_but_closed") {
            let program = match each["program"].as_str() {
                Some("unknown") => "a program".to_string(),
                _ => part(each, "program"),
            };
            lines.push(format!("- {}: {program}", part(each, "port")));
        }
    }
    if !list(answer, "other_rules").is_empty() {
        lines.push("Rules of other programs:".to_string());
        for each in list(answer, "other_rules") {
            lines.push(format!(
                "- {} ({}): {}",
                part(each, "table"),
                each["program"]
                    .as_str()
                    .map_or("unknown".to_string(), |program| word(program, 60)),
                match from_words(&each["ports"]) {
                    ports if ports.is_empty() => "no ports open past the file".to_string(),
                    ports => format!("open past the file: {ports}"),
                }
            ));
        }
    }
    if !list(answer, "refused_lately").is_empty() {
        lines.push("Refused in the last hour:".to_string());
        for each in list(answer, "refused_lately") {
            lines.push(format!(
                "- {} on {}, {} times",
                part(each, "address"),
                part(each, "port"),
                each["times"]
            ));
        }
    }
    if !list(answer, "left_from_firewalld").is_empty() {
        lines.push("Not taken over from firewalld:".to_string());
        for each in list(answer, "left_from_firewalld") {
            lines.push(format!("- {}", word(each.as_str().unwrap_or_default(), 300)));
        }
    }
    next_words(list(answer, "next"), &mut lines);
    lines
}
