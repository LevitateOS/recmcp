//! The tools of a full system: what the computer is and what needs attention
//! (`system`), its logs, the spare root (`prepare_root`), and software for
//! everyone, which goes into the spare root, or into the running one where there
//! is no other. Behind the feature `system`.
//!
//! A change here needs the grant of the account ([`crate::grant`]) and goes
//! through root's helper; the tools say that before anything else, and name
//! the command the person can type where there is none.

use super::spare::Spare;
use super::{
    account_name, args, bad, bytes_words, go, nothing_reply, op_named, read, refused, reply, text_of, texts_of, word,
    world_for, Caller, Doc, Out, Plan, Verb,
};
use crate::ask::{ConfirmedBy, Question, Stop};
use crate::grant::{self, Level, Roots, Standing};
use crate::helper;
use crate::host;
use crate::ops::{self, Op};
use crate::run::unix_secs;
use crate::wire::FailureKind;
use serde_json::{json, Map, Value};

/// What a change that went into the spare root says, after it began.
const SPARE: &str = "It goes into the spare root, and the running system stays as it is. Nothing there is active until the computer starts into that root; `system` says which root starts next.";
/// The same where there is no spare root.
const RUNNING: &str = "It goes into the running system: this computer has one root, and no other one to go back to.";
/// What a change that goes into the spare root says of the question.
const GRANTED: &str = "The grant of this account allowed it, so nobody was asked.";

// ------------------------------------------------------- software for everyone

/// What a change for everyone comes to: nothing for Recipe to approve, because
/// it refuses `--approve` with `--system`, and the helper holds the change to
/// its grant ([`crate::ask::need`]). Into the spare root it asks nobody, because
/// the grant was the yes. With one root it goes into the running system, and
/// then the person is asked with the same facts as for their own software.
pub(super) fn plan_everyone(caller: &Caller, op: &'static Op, args: &Value) -> Result<Plan, Stop> {
    let checked = ops::check(op, args, caller.side.by())?;
    let mut args = checked.args();
    if matches!(
        op.name,
        "recipe.source-add" | "recipe.source-remove" | "recipe.refresh" | "recipe.cleanup" | "recipe.cleanup-logs"
    ) {
        return other_everyone(op, args);
    }
    let names = match op.name {
        "recipe.install" | "recipe.remove" => vec![text_of(&args, "name")],
        "recipe.update" => texts_of(&args, "names"),
        other => {
            return Err(bad(format!(
                "`{}` is not a change for everyone. Those are install, update and remove.",
                word(other, 60)
            )))
        }
    };
    if let Some(map) = args.as_object_mut() {
        for key in ["keep", "only_program"] {
            match map.get(key) {
                None => {}
                Some(Value::Bool(false)) if key == "only_program" => {
                    map.remove(key);
                }
                Some(_) => {
                    return Err(refused(format!(
                        "`{key}` is only for your own software (`place` `me`). Software for everyone goes through root's helper, which takes no options. Nothing was changed."
                    )))
                }
            }
        }
    }
    let question = if grant::roots() == Ok(Roots::One) {
        // A grant that is missing is said before Recipe is asked for the facts.
        helper::may(op, &args)?;
        Some(at_once(caller, op, &args, &names)?)
    } else {
        None
    };
    Ok(Plan {
        op,
        args,
        question,
        approvals: Vec::new(),
        programs: names.into_iter().map(|name| (name, String::new())).collect(),
        nothing: None,
        left_out: Vec::new(),
    })
}

/// A change for everyone that is not about one program: the system's sources,
/// and what its changes left behind. A missing grant is said first, then what
/// no grant covers, and only then the question, which is asked every time for
/// the sources, and never for a cleanup (it deletes what Recipe fetches or makes
/// again).
fn other_everyone(op: &'static Op, args: Value) -> Result<Plan, Stop> {
    helper::may(op, &args)?;
    let plan = match op.name {
        "recipe.source-add" => {
            helper::everyone_source(&args).map_err(|why| refused(format!("Nothing was changed: {why}.")))?;
            super::plan_source(op, args)?
        }
        "recipe.source-remove" | "recipe.refresh" => super::plan_source(op, args)?,
        _ => Plan {
            op,
            args,
            question: None,
            approvals: Vec::new(),
            programs: Vec::new(),
            nothing: None,
            left_out: Vec::new(),
        },
    };
    Ok(plan)
}

/// The question of a change for everyone that goes into the running system.
fn at_once(caller: &Caller, op: &Op, args: &Value, names: &[String]) -> Result<Question, Stop> {
    let whole = format!("for everyone on {}, in the running system", crate::mcp::system());
    let command = crate::ask::in_terminal(op.name, args);
    const NO_WAY_BACK: &str = "This computer has one root, so there is no other one to go back to.";
    if op.name == "recipe.remove" {
        let plain = names[0].rsplit(':').next().unwrap_or(&names[0]);
        let installed = read(caller, "recipe.installed", json!({"place": "everyone"}))?;
        let version = installed["packages"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|package| text_of(package, "name") == plain)
            .map(|package| text_of(package, "version"))
            .unwrap_or_default();
        return super::question(
            format!(
                "Remove {whole}:\n{} {}\nEverybody who uses it loses it at once. What it wrote in /etc and /var stays.\n{NO_WAY_BACK}\nCommand: {command}",
                super::plain_word(plain, 130),
                super::plain_word(&version, 60)
            ),
            "Remove",
            "Do not remove",
        );
    }
    let verb = if op.name == "recipe.update" { Verb::Update } else { Verb::Install };
    let world = world_for(caller, true)?;
    let wanted: Vec<_> = names.iter().map(|name| (name.clone(), None)).collect();
    let (facts, named) = super::gather(caller, &world, &wanted)?;
    super::runnable(&facts, named)?;
    let new = super::new_in(&read(caller, "recipe.updates", json!({"place": "everyone"}))?);
    super::fetch_question(verb, &whole, &facts, named, &new, &format!("{command}\n{NO_WAY_BACK}"))
}

/// Where a change for everyone goes, for its answer.
fn where_it_goes() -> &'static str {
    match grant::roots() {
        Ok(Roots::One) => RUNNING,
        _ => SPARE,
    }
}

/// Begin one change for everyone and say what it is.
fn begin(caller: &Caller, tool: &'static str, change: &str, args: Value, present: &str) -> Out {
    let op = op_named(caller, change)?;
    let plan = plan_everyone(caller, op, &args)?;
    started(caller, tool, &plan, present)
}

fn started(caller: &Caller, tool: &'static str, plan: &Plan, present: &str) -> Out {
    let started = go(caller, tool, plan, None)?;
    let mut more = Vec::new();
    if started.confirmed == ConfirmedBy::Nobody {
        more.push(GRANTED.to_string());
    }
    more.push(where_it_goes().to_string());
    super::started_reply_with(caller, plan, started, present, &more)
}

/// One program in a call: Recipe takes one name for everyone.
fn one(tool: &str, names: &[String]) -> Result<(), Stop> {
    if names.len() == 1 {
        return Ok(());
    }
    Err(bad(format!(
        "`{tool}` with `for` `everyone` takes one program in a call, and {} came. Call it once for each: {}.",
        names.len(),
        names.iter().map(|name| word(name, 80)).collect::<Vec<_>>().join(", ")
    )))
}

pub(super) fn install_everyone(caller: &Caller, names: Vec<String>) -> Out {
    one("install", &names)?;
    // The system's own recipes are the ones that can go there.
    let world = world_for(caller, true)?;
    let entry = world.pick(&names[0], None)?;
    if let Some(why) = super::why_not_for(entry, true) {
        return Err(refused(format!(
            "Nothing was changed. `{}` cannot be installed: Recipe says: {}",
            word(&names[0], 80),
            super::sentence(&why, 300)
        )));
    }
    begin(caller, "install", "recipe.install", json!({"place": "everyone", "name": names[0]}), "Installing for everyone:")
}

pub(super) fn update_everyone(caller: &Caller, names: Vec<String>) -> Out {
    let updates = read(caller, "recipe.updates", json!({"place": "everyone"}))?;
    let waiting: Vec<String> = updates["updates"].as_array().into_iter().flatten().map(|update| text_of(update, "name")).collect();
    let mut left_out: Vec<Value> = Vec::new();
    let mut chosen: Vec<String> = Vec::new();
    if names.is_empty() {
        chosen = waiting;
    } else {
        for name in &names {
            let plain = name.rsplit(':').next().unwrap_or(name);
            if waiting.iter().any(|each| each == plain) {
                chosen.push(plain.to_string());
            } else {
                left_out.push(json!({"name": plain, "why": "It has no update for everyone: it is not installed there, or its recipe is as new as the installed one."}));
            }
        }
    }
    chosen.sort();
    chosen.dedup();
    if chosen.is_empty() {
        let op = op_named(caller, "recipe.update")?;
        let nothing = if left_out.is_empty() {
            "Nothing to update: every program of the system is as new as its recipe."
        } else {
            "Nothing was updated, and nobody was asked."
        };
        return nothing_reply(&Plan {
            op,
            args: json!({}),
            question: None,
            approvals: Vec::new(),
            programs: Vec::new(),
            nothing: Some(nothing.to_string()),
            left_out,
        });
    }
    let op = op_named(caller, "recipe.update")?;
    let mut plan = plan_everyone(caller, op, &json!({"place": "everyone", "names": chosen}))?;
    plan.left_out = left_out;
    started(caller, "update", &plan, "Updating for everyone:")
}

pub(super) fn remove_everyone(caller: &Caller, names: Vec<String>, keep: bool) -> Out {
    one("remove", &names)?;
    if keep {
        return Err(refused(
            "`keep_files` is only for your own software (`for` `me`). Software for everyone goes through root's helper, which takes no options. Nothing was changed.",
        ));
    }
    let plain = names[0].rsplit(':').next().unwrap_or(&names[0]).to_string();
    let installed = read(caller, "recipe.installed", json!({"place": "everyone"}))?;
    if !installed["packages"].as_array().into_iter().flatten().any(|package| text_of(package, "name") == plain) {
        return Err(refused(format!(
            "`{}` is not installed for everyone, so there is nothing to remove. `installed` with `for` `everyone` lists what is.",
            word(&plain, 80)
        )));
    }
    begin(caller, "remove", "recipe.remove", json!({"place": "everyone", "name": names[0]}), "Removing for everyone:")
}

// -------------------------------------------------------------------- recover

/// What Recipe says of a system change that is not finished, from `recipe
/// --system installed`: its `system_change`, with the state `running`,
/// `interrupted` or `unknown`. None where there is none, or Recipe could not be
/// asked.
fn unfinished(caller: &Caller) -> Option<Value> {
    let installed = read(caller, "recipe.installed", json!({"place": "everyone"})).ok()?;
    installed["system_change"].is_object().then(|| installed["system_change"].clone())
}

pub(super) fn recover(arguments: &Value, caller: &Caller) -> Out {
    args(arguments, "recover", &[])?;
    let op = op_named(caller, "recipe.recover")?;
    let checked = ops::check(op, &json!({}), caller.side.by())?;
    // A grant that is missing is said before Recipe is asked anything.
    helper::may(op, &checked.args())?;
    let cut = unfinished(caller);
    let mut doc = Doc::new();
    let what = match &cut {
        None => {
            doc.line("Recipe reports no system change that was cut off, so there is nothing to recover. Nothing was changed, and nobody was asked.");
            return reply(doc, json!({"run": null, "confirmed_by": "nobody"}));
        }
        Some(cut) if cut["state"] == "running" => {
            return Err(refused("Nothing was changed: a system change is running now, so it is not cut off. Follow it with `run_status`, and ask again if it ends without finishing."));
        }
        Some(cut) => word(&text_of(cut, "operation"), 80),
    };
    let question = if grant::roots() == Ok(Roots::One) {
        Some(super::question(
            format!(
                "Finish or undo a system change that was cut off, in the running system of {}:\nA power cut or a crash stopped a change ({what}) in the middle. Recipe finishes it or undoes it, by how far it got, and runs what the change still lacks.\nThis computer has one root, so there is no other one to go back to. When a path holds neither version, Recipe changes nothing more and says so.\nCommand: {}",
                crate::mcp::system(),
                crate::ask::in_terminal(op.name, &checked.args())
            ),
            "Finish or undo it",
            "Leave it as it is",
        )?)
    } else {
        None
    };
    let plan = Plan {
        op,
        args: checked.args(),
        question,
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let started = go(caller, "recover", &plan, None)?;
    let Some(id) = started.run.clone() else {
        return Err(super::failed("The change did not start a run. This is a fault in this program."));
    };
    let ended = super::quick(caller, &id)?;
    doc.line(format!("Finishing or undoing the system change that was cut off ({what}). Run {id}."));
    match started.confirmed {
        ConfirmedBy::Nobody => doc.line(GRANTED),
        other => doc.line(super::confirmed_words(other)),
    };
    doc.line(where_it_goes());
    doc.line(format!(
        "When Recipe finds that a path holds neither the old nor the new version, it changes nothing more and the run fails with that message. What to do then is the person's choice: `{}` deletes the journal and the staged files and keeps the root as it is.",
        host::as_admin("recipe --system recover --abandon")
    ));
    doc.line(if ended.is_some() {
        "It has already finished, and it went well.".to_string()
    } else {
        super::next_line(caller, &id)
    });
    reply(doc, json!({"run": id, "confirmed_by": super::confirmed_name(started.confirmed)}))
}

// ----------------------------------------------------------------- prepare_root

pub(super) fn prepare_root(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "prepare_root", &["what", "discard", "reinstall", "fresh", "allow_no_unlock", "take"])?;
    let (discard, reinstall) = (a.flag("discard")?, a.flag("reinstall")?);
    let (fresh, no_unlock) = (a.flag("fresh")?, a.flag("allow_no_unlock")?);
    let take = takes(arguments)?;
    if !take.is_empty() && a.need("what")? != "combine" {
        return Err(bad("`take` goes with `what` `combine`."));
    }
    if grant::roots() == Ok(Roots::One) {
        return one_root(caller, a.need("what")?, discard, fresh, reinstall, no_unlock);
    }
    let (name, title) = match a.need("what")? {
        "copy" if reinstall => return Err(bad("`reinstall` goes with `what` `update`.")),
        "copy" if no_unlock => return Err(bad("`allow_no_unlock` goes with `what` `update`.")),
        "copy" => ("recab.copy", "Making the spare root a copy of the running root."),
        "update" => ("recab.update", if reinstall { "Installing the release again into the spare root." } else { "Installing the newest release into the spare root." }),
        "combine" if discard || reinstall || fresh || no_unlock => {
            return Err(bad("`what` `combine` takes `take` and nothing else."))
        }
        "combine" => ("recab.combine", "Bringing the changes of both roots into the spare root."),
        _ => return Err(bad("`what` is `copy`, `combine` or `update`.")),
    };
    let mut change = Map::new();
    for (key, root) in [("take_a", "A"), ("take_b", "B")] {
        let ids: Vec<&str> = take.iter().filter(|(each, _)| each == root).map(|(_, id)| id.as_str()).collect();
        if !ids.is_empty() {
            change.insert(key.to_string(), json!(ids));
        }
    }
    for (key, set) in [("discard", discard), ("reinstall", reinstall), ("fresh", fresh), ("allow_no_unlock", no_unlock)] {
        if set {
            change.insert(key.to_string(), json!(true));
        }
    }
    let op = op_named(caller, name)?;
    let change = Value::Object(change);
    let checked = ops::check(op, &change, caller.side.by())?;
    // What cannot be undone is the person's alone, with or without a grant.
    if discard || fresh || no_unlock {
        return Err(refused(lost(caller, name == "recab.update", &checked.args())));
    }
    if name == "recab.combine" {
        combine_clashes(caller, &take, &checked.args())?;
    }
    helper::may(op, &checked.args())?;
    let plan = Plan {
        op,
        args: checked.args(),
        question: None,
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let started = go(caller, "prepare_root", &plan, None)?;
    let Some(id) = started.run.clone() else {
        return Err(super::failed("The change did not start a run. This is a fault in this program."));
    };
    let ended = super::quick(caller, &id)?;
    let mut doc = Doc::new();
    doc.line(format!("{title} Run {id}."));
    doc.line(GRANTED);
    doc.line(match name {
        "recab.copy" => "The spare root is a copy only when the run has finished. The running system stays as it is, and the spare root starts only if somebody chooses it. recab refuses when the spare root has changes of its own: `root_changes` lists them.",
        "recab.combine" => "The spare root holds both roots' changes only when the run has finished; if it is cut off, the same call finishes it. The running system stays as it is, and the spare root starts only if somebody chooses it, with `start_root`.",
        _ => "When the run has finished the spare root holds the release, and the next start goes into it, once. Nothing there is active until then: `restart` does it after the person says yes, or they do it when it suits them.",
    });
    doc.line(if ended.is_some() {
        "It has already finished, and it went well.".to_string()
    } else {
        super::next_line(caller, &id)
    });
    reply(doc, json!({"run": id, "confirmed_by": super::confirmed_name(started.confirmed)}))
}

/// `prepare_root` on a computer with one root: only `update` has a meaning, and
/// it installs the release into the running system (`recupdate apply`), after
/// the person says yes. There is no spare root to copy into or to throw away.
fn one_root(caller: &Caller, what: &str, discard: bool, fresh: bool, reinstall: bool, no_unlock: bool) -> Out {
    match what {
        "copy" | "combine" => {
            return Err(refused(
                "Nothing was changed: this computer has one root, so there is no spare root to copy or combine into. `install`, `update` and `remove` with `for` `everyone` change the running system.",
            ))
        }
        "update" => {}
        _ => return Err(bad("`what` is `copy`, `combine` or `update`.")),
    }
    if discard || fresh {
        return Err(refused(format!(
            "Nothing was changed: `{}` is about the spare root, and this computer has one root.",
            if discard { "discard" } else { "fresh" }
        )));
    }
    let op = op_named(caller, "release.apply")?;
    let mut change = Map::new();
    for (key, set) in [("reinstall", reinstall), ("allow_no_unlock", no_unlock)] {
        if set {
            change.insert(key.to_string(), json!(true));
        }
    }
    let change = Value::Object(change);
    let checked = ops::check(op, &change, caller.side.by())?;
    if no_unlock {
        return Err(refused(format!(
            "Nothing was changed. The person does this themselves, in a terminal: `{}`.\nIt installs a release into the running system of {}. This computer has one root, so there is no other one to go back to.\nThe release's initramfs may go in without the unlock step: on an encrypted installation the computer will not start after the restart unless the person replaces the initramfs before it. This is for a person who will do that.\nAfter the person has run it, read `system`.",
            crate::ask::in_terminal("release.apply", &checked.args()),
            crate::mcp::system()
        )));
    }
    helper::may(op, &checked.args())?;
    let question = super::question(release_question(caller, &checked.args()), "Install it", "Do not install it")?;
    let plan = Plan {
        op,
        args: checked.args(),
        question: Some(question),
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let started = go(caller, "prepare_root", &plan, None)?;
    let Some(id) = started.run.clone() else {
        return Err(super::failed("The change did not start a run. This is a fault in this program."));
    };
    let ended = super::quick(caller, &id)?;
    let mut doc = Doc::new();
    doc.line(format!(
        "{} into the running system. Run {id}.",
        if reinstall { "Installing the release again" } else { "Installing the newest release" }
    ));
    doc.line(super::confirmed_words(started.confirmed));
    doc.line("The release's kernel becomes the default boot entry, and takes effect at the next start: `restart` does it after the person says yes, or they do it when it suits them. There is no other root to go back to.");
    doc.line(if ended.is_some() {
        "It has already finished, and it went well.".to_string()
    } else {
        super::next_line(caller, &id)
    });
    reply(doc, json!({"run": id, "confirmed_by": super::confirmed_name(started.confirmed)}))
}

/// The question for a release that goes into the running system, from what the
/// system already knows of the newest one (nothing asks the network).
fn release_question(caller: &Caller, args: &Value) -> String {
    let command = crate::ask::in_terminal("release.apply", args);
    let reinstall = args["reinstall"].as_bool() == Some(true);
    let mut text = format!("Install a release into the running system of {}:\n", crate::mcp::system());
    let known = read(caller, "release.known", json!({})).ok();
    let installed = known.as_ref().map(|known| &known["installed"]);
    match (reinstall, known.as_ref().and_then(newer_release)) {
        (true, _) => text.push_str(&format!(
            "The release this system has, {}, is installed again.\n",
            installed.map(|each| word(&text_of(each, "version"), 40)).filter(|each| !each.is_empty()).unwrap_or_else(|| "whichever it is".to_string())
        )),
        (false, Some(available)) => text.push_str(&format!(
            "The newest release the daily check found: {} (serial {}){}.\n",
            word(&text_of(available, "version"), 40),
            available["serial"].as_u64().unwrap_or(0),
            if text_of(available, "date").is_empty() { String::new() } else { format!(", of {}", word(&text_of(available, "date"), 20)) }
        )),
        (false, None) => text.push_str("The daily check knows of no newer release, or has not run. recupdate asks the update channel itself, and refuses when there is nothing newer.\n"),
    }
    text.push_str("All the system's software moves to that release, in the running system. This computer has one root, so there is no other one to go back to.\nThe release's kernel becomes the default boot entry. It takes effect at the next start, which `restart` does after the person says yes.\n");
    text.push_str(&format!("Command: {command}"));
    text
}

/// The refusal that says what is lost by what cannot be undone in the spare root:
/// throwing away what only it has (`discard`), making its file system anew (`fresh`), and
/// letting an encrypted system's initramfs in without its unlock step
/// (`allow_no_unlock`), from what recab says about it, with the command for the
/// person.
fn lost(caller: &Caller, update: bool, args: &Value) -> String {
    let flag = |name: &str| args[name].as_bool() == Some(true);
    let (discard, fresh, no_unlock, reinstall) = (flag("discard"), flag("fresh"), flag("allow_no_unlock"), flag("reinstall"));
    let standing = grant::standing();
    let here = crate::mcp::system();
    let mut text = format!(
        "Nothing was changed. The person does this themselves, in a terminal: `{}`.\nWhat it would do to the spare root of {here}, and nobody can undo:\n",
        crate::ask::in_terminal(if update { "recab.update" } else { "recab.copy" }, args)
    );
    let state = status(caller, &standing);
    let other = state.as_ref().map(|status| super::plain_word(&text_of(status, "other"), 20)).ok();
    if fresh {
        match (&other, state.as_ref().ok().and_then(|status| status["other_mount"].as_str())) {
            (Some(other), mount) => text.push_str(&format!(
                "Make root {other}{} anew: its file system is created again and everything on it is erased, also a file system that is not this installation's. Without this recab keeps one that is not its own ext4.\n",
                mount.map(|mount| format!(" (mounted at {})", super::plain_word(mount, 80))).unwrap_or_default()
            )),
            (None, _) => text.push_str("Make the spare root's file system anew: everything on it is erased, also a file system that is not this installation's. Which root it is could not be read from recab.\n"),
        }
    }
    if no_unlock {
        text.push_str(&format!(
            "Let the release's initramfs go into root {} without the unlock step. On an encrypted installation that root will not start unless the person replaces its initramfs before it starts. This is for a person who will do that.\n",
            other.as_deref().unwrap_or("the spare root")
        ));
    }
    if discard || fresh {
        match &state {
            Ok(status) => {
                let (booted, other) = (super::plain_word(&text_of(status, "booted"), 20), super::plain_word(&text_of(status, "other"), 20));
                if discard {
                    text.push_str(&format!("The programs installed, updated or removed only in root {other} and the files changed by hand there are lost for good, also what a combine that did not finish kept of them.\n"));
                    match root_read(caller, &standing, "recab.changes") {
                        Ok(answer) => {
                            let own = changes_in(&answer["changes"], &other);
                            // Without a record of the last copy the list is empty or short.
                            if answer["by_hand_checked"].as_bool() != Some(true) || answer["relation"] == "unknown" {
                                text.push_str(&format!("Root {other} could not be compared, so what it has of its own is not fully known.\n"));
                                if !own.is_empty() {
                                    text.push_str(&format!("Known to be only there:\n{}", listed(&own, NAMED)));
                                }
                            } else if own.is_empty() {
                                text.push_str(&format!("recab reports no change of its own in root {other} now. What is there is overwritten all the same.\n"));
                            } else {
                                text.push_str(&format!("Only in root {other}:\n{}", listed(&own, NAMED)));
                            }
                        }
                        Err(why) => text.push_str(&format!("Which these are could not be read: {why}\n")),
                    }
                }
                match (status["other_holds"].as_str(), Spare::read(caller, status).holds()) {
                    (Some("previous"), Some(holds)) => text.push_str(&format!("It holds {holds}. After this there is no previous system to start.\n")),
                    (Some("update"), Some(holds)) => text.push_str(&format!("It holds {holds}. That is overwritten too.\n")),
                    _ => {}
                }
                if status["other_writing"]["since"].is_string() {
                    text.push_str("A Recipe write into it is not recorded as finished: it may still be running. What it wrote stays, and this overwrites it.\n");
                }
                text.push_str(&if update {
                    format!("Then the {} is installed into root {other}.\n", if reinstall { "release the system has" } else { "newest release" })
                } else {
                    format!("Then root {other} is a fresh copy of root {booted}.\n")
                });
                text.push_str(&format!("Root {booted} is not changed.\n"));
            }
            Err(why) => text.push_str(&format!("What is in the spare root is not known, because recab's state could not be read: {why}\nAll of it is lost.\n")),
        }
    }
    text.push_str("After the person has run it, read `system`.");
    text
}

// ----------------------------------------------------- the two roots' changes

/// How many changes a question or a refusal names.
const NAMED: usize = 8;
/// How many clashes.
const CLASHES: usize = 20;

/// `take` of `prepare_root`: which root's side stays, for each clash.
fn takes(arguments: &Value) -> Result<Vec<(String, String)>, Stop> {
    let wrong = || bad("`take` is a list of {\"root\": \"A\" or \"B\", \"id\": \"package:NAME\" or \"file:/PATH\"}, one for each clash.");
    let list = match &arguments["take"] {
        Value::Null => return Ok(Vec::new()),
        Value::Array(list) => list,
        _ => return Err(wrong()),
    };
    let mut takes: Vec<(String, String)> = Vec::new();
    for each in list {
        let (root, id) = match (each["root"].as_str(), each["id"].as_str()) {
            (Some(root @ ("A" | "B")), Some(id)) if each.as_object().is_some_and(|each| each.len() == 2) => (root, id),
            _ => return Err(wrong()),
        };
        if takes.iter().any(|(_, taken)| taken == id) {
            return Err(bad("`take` names one id twice."));
        }
        takes.push((root.to_string(), id.to_string()));
    }
    Ok(takes)
}

/// One change of a root, as recab's answers have it, in a line.
pub(super) fn change_line(change: &Value) -> String {
    let name = word(&text_of(change, "name"), 100);
    let action = word(&text_of(change, "action"), 20);
    let hand = if change["by_hand"].as_bool() == Some(true) { " by hand" } else { "" };
    let version = |key: &str| change[key].as_str().map(|each| word(each, 40));
    match text_of(change, "kind").as_str() {
        "files" => format!("{name}: {} files {action}{hand}", change["count"].as_u64().unwrap_or(0)),
        "file" => format!("{name}: {action}{hand}"),
        kind => {
            let name = if kind == "release" { "the release".to_string() } else { name };
            match (version("from"), version("to")) {
                (Some(from), Some(to)) if from != to => format!("{name}: {action} from {from} to {to}"),
                (_, Some(version)) | (Some(version), None) => format!("{name}: {action} {version}"),
                (None, None) => format!("{name}: {action}"),
            }
        }
    }
}

/// The lines of the changes only root `root` has.
pub(super) fn changes_in(changes: &Value, root: &str) -> Vec<String> {
    changes
        .as_array()
        .into_iter()
        .flatten()
        .filter(|change| change["root"].as_str() == Some(root))
        .map(change_line)
        .collect()
}

/// The first `most` of `lines`, each with a dash, and how many are left out.
pub(super) fn listed(lines: &[String], most: usize) -> String {
    let mut text: String = lines.iter().take(most).map(|line| format!("- {line}\n")).collect();
    if lines.len() > most {
        text.push_str(&format!("- and {} more (`root_changes` lists them)\n", lines.len() - most));
    }
    text
}

/// What one side of a clash has, in words.
fn side(clash: &Value, root: &str) -> String {
    let side = &clash[root];
    // A program with a file changed by hand is said in a sentence with its path.
    let what = side["version"].as_str().or(side["description"].as_str()).unwrap_or("nothing");
    word(what, 160)
}

fn clash_lines(plan: &Value) -> Vec<String> {
    plan["clashes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|clash| format!("{}: root A has {}, root B has {}", word(&text_of(clash, "id"), 120), side(clash, "A"), side(clash, "B")))
        .collect()
}

/// `what` `combine` with clashes is refused: whichever side stays, the other's
/// version is lost from the spare root, and that choice is the person's alone.
/// The refusal has both sides of each clash and the command. Without clashes
/// nothing is lost that a copy would not lose.
fn combine_clashes(caller: &Caller, take: &[(String, String)], args: &Value) -> Result<(), Stop> {
    let plan = root_read(caller, &grant::standing(), "recab.combine-plan");
    if take.is_empty() {
        // A plan that cannot be read is left to recab, which refuses clashes
        // itself: it may be a run that was cut off, which this call finishes.
        let clashes = plan.map(|plan| clash_lines(&plan)).unwrap_or_default();
        if clashes.is_empty() {
            return Ok(());
        }
        return Err(refused(format!(
            "Nothing was changed: both roots changed these, and only one side of each can stay:\n{}Which side stays is the person's choice, and no grant covers it. Show them both sides; `root_changes` with `plan` true has the lines that differ in text files. They do it in the Recab window, or in a terminal: `{}` lists the clashes, and `{}` takes one `--take A ID` or `--take B ID` for each. This call with `take` answers with the whole command for their choice.\nAfter the person has run it, read `system`.",
            listed(&clashes, CLASHES),
            host::as_admin("recab combine --dry-run"),
            host::as_admin("recab combine")
        )));
    }
    let command = crate::ask::in_terminal("recab.combine", args);
    let own = format!("The person does this themselves, in a terminal: `{command}`.\n");
    let after = "After the person has run it, read `system`.";
    let plan = match plan {
        Ok(plan) => plan,
        Err(why) => return Err(refused(format!("Nothing was changed. {own}What it would leave out could not be read: {why} `{}` lists it. A combine that was cut off is finished by the same call without `take`.\n{after}", host::as_admin("recab combine --dry-run")))),
    };
    let clashes = plan["clashes"].as_array().cloned().unwrap_or_default();
    if let Some((_, id)) = take.iter().find(|(_, id)| clashes.iter().all(|clash| clash["id"].as_str() != Some(id))) {
        return Err(refused(format!("Nothing was changed: `{}` is not something both roots changed. `root_changes` with `plan` true lists what is.", word(id, 120))));
    }
    let open: Vec<Value> = clashes.iter().filter(|clash| !take.iter().any(|(_, id)| clash["id"].as_str() == Some(id))).cloned().collect();
    if !open.is_empty() {
        return Err(refused(format!("Nothing was changed: these clashes have no side in `take` yet, and the person chooses it:\n{}", listed(&clash_lines(&json!({"clashes": open})), CLASHES))));
    }
    let (into, from) = (super::plain_word(&text_of(&plan, "into"), 2), super::plain_word(&text_of(&plan, "from"), 2));
    let lines: Vec<String> = clashes
        .iter()
        .map(|clash| {
            let id = text_of(clash, "id");
            let root = take.iter().find(|(_, taken)| *taken == id).map_or("", |(root, _)| root.as_str());
            let other = if root == "A" { "B" } else { "A" };
            let gone = if other == into { "is lost for good".to_string() } else { format!("stays only in root {other}") };
            format!("{}: root {root}'s stays ({}); root {other}'s ({}) {gone}", word(&id, 120), side(clash, root), side(clash, other))
        })
        .collect();
    Err(refused(format!(
        "Nothing was changed. {own}Root {into} becomes a copy of root {from} and gets back what only it had. Where both changed the same thing, one side stays:\n{}Root {from} is not changed.\n{after}",
        listed(&lines, CLASHES)
    )))
}

// --------------------------------------------------------------- root_changes

pub(super) fn root_changes(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "root_changes", &["plan"])?;
    let with_plan = a.flag("plan")?;
    if grant::roots() == Ok(Roots::One) {
        return Err(refused("Nothing was read: this computer has one root, so there is nothing to compare."));
    }
    let standing = grant::standing();
    let read = |name| {
        root_read(caller, &standing, name).map_err(|why| refused(format!("Nothing was changed: {why} It needs the level `prepare` (`{}`), or the person runs `{}`.", grant::this_as_admin("allow prepare"), host::as_admin("recab changes"))))
    };
    let changes = read("recab.changes")?;
    let (booted, other) = (super::plain_word(&text_of(&changes, "booted"), 2), super::plain_word(&text_of(&changes, "other"), 2));
    let unfinished = changes["unfinished"].as_str();
    // Without it recab did not read the roots: an empty list says nothing.
    let compared = changes["by_hand_checked"].as_bool() == Some(true);
    let relation = match text_of(&changes, "relation") {
        relation if !compared && relation == "same" => "unknown".to_string(),
        relation => relation,
    };
    let mut doc = Doc::new();
    doc.line(format!("Root {booted} runs; root {other} is the spare one."));
    match unfinished {
        Some("copy") => { doc.line(format!("A copy or update into root {other} did not finish, so it is not whole. `prepare_root` with `what` `copy` copies the running system into it again.")); }
        Some("combine") => { doc.line(format!("A combine did not finish: root {other} does not have all of its changes back yet, and recab keeps them. `prepare_root` with `what` `combine` and no `take` finishes it.")); }
        Some("recipe") => { doc.line(format!("A change of a program into root {other} did not finish. The same change again finishes it.")); }
        _ => {}
    }
    if compared {
        doc.line(relation_words(&relation, &booted, &other));
    } else {
        doc.line("The two roots could not be compared. What is listed here is not all there may be, and nothing listed does not mean nothing changed.");
    }
    for root in [&booted, &other] {
        let own = changes_in(&changes["changes"], root);
        if !own.is_empty() {
            doc.quoted(&format!("recab, only in root {root}"), &listed(&own, 60), 4000);
        }
    }
    if let Some(note) = changes["note"].as_str() {
        doc.line(format!("recab says: {}", word(note, 300)));
    }
    let mut plan = Value::Null;
    if with_plan && (unfinished.is_some() || !compared) {
        doc.line("No plan for a combine can be made now.");
    } else if with_plan && relation == "unknown" {
        // recab refuses to combine without a record of the last copy.
        doc.line("No plan for a combine can be made: it cannot be told which root made which change. `prepare_root` with `what` `copy` starts the record, and overwrites the spare root.");
    } else if with_plan {
        plan = read("recab.combine-plan")?;
        let clashes = clash_lines(&plan);
        if clashes.is_empty() {
            doc.line("A combine would keep everything of both: nothing clashes. `prepare_root` with `what` `combine` does it.");
        } else {
            doc.line("A combine needs a side for each of these. The person chooses it and combines in a terminal; `prepare_root` with `what` `combine` and `take` answers with the command:");
            doc.quoted("recab, clashes", &listed(&clashes, 40), 3000);
            for clash in plan["clashes"].as_array().into_iter().flatten().take(10) {
                for root in ["A", "B"] {
                    let lines = texts_of(&clash[root], "lines");
                    if !lines.is_empty() {
                        let id = text_of(clash, "id");
                        let what = if id.starts_with("package:") { "files changed by hand in" } else { "lines only in" };
                        doc.quoted(&format!("{}, {what} root {root}", word(&id, 100)), &lines.join("\n"), 1000);
                    }
                }
            }
        }
    }
    reply(doc, json!({"relation": relation, "changes": changes["changes"], "plan": plan, "by_hand_checked": compared, "unfinished": unfinished}))
}

/// recab's word for how the two roots stand to each other, in a sentence.
fn relation_words(relation: &str, booted: &str, other: &str) -> String {
    match relation {
        "same" => "Both have the same system.".to_string(),
        "ahead" => format!("Only root {other} has changes of its own."),
        "behind" => format!("Root {other} is behind root {booted}."),
        "both" => "Each has changes the other lacks: `prepare_root` with `what` `combine` brings them together.".to_string(),
        _ => format!("What root {other} has and root {booted} lacks cannot be told."),
    }
}

// ----------------------------------------------------------------------- system

/// A read that failed, in words.
fn why(stop: Stop) -> String {
    match stop {
        Stop::Failed(failure) => super::sentence(&failure.text, 300),
        _ => "it was not answered.".to_string(),
    }
}

/// What recab says of the roots. Where this account may not read it and has a
/// grant, root's helper reads it.
pub(super) fn status(caller: &Caller, standing: &Standing) -> Result<Value, String> {
    root_read(caller, standing, "recab.status")
}

/// One of recab's reads, the same way.
pub(super) fn root_read(caller: &Caller, standing: &Standing, name: &'static str) -> Result<Value, String> {
    let answer = match read(caller, name, json!({})) {
        Ok(answer) => answer,
        Err(Stop::Failed(failure)) if failure.kind == FailureKind::NeedsAdmin && standing.level >= Level::Prepare => {
            helper::read(name).map_err(|failure| super::sentence(&failure.text, 300))?
        }
        Err(Stop::Failed(failure)) if failure.kind == FailureKind::NeedsAdmin => {
            return Err(format!(
                "{} {}",
                super::sentence(&failure.text, 200),
                standing.why.clone().unwrap_or_default()
            ))
        }
        Err(other) => return Err(why(other)),
    };
    if answer["available"].as_bool() == Some(false) {
        return Err(super::sentence(&text_of(&answer, "why"), 300));
    }
    Ok(answer)
}

/// One part of the answer: its lines, and the answer it was made from.
struct Part {
    lines: Vec<String>,
    data: Value,
}

type Found = Result<Part, String>;

/// The parts of `system` that can be asked for alone.
const PARTS: &[&str] = &["roots", "release", "boot", "services", "disks", "network"];

pub(super) fn system(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "system", &["part"])?;
    let only = match a.text("part")? {
        None => None,
        Some(part) if PARTS.contains(&part) => Some(part),
        Some(_) => return Err(bad("`part` is `roots`, `release`, `boot`, `services`, `disks` or `network`.")),
    };
    let standing = grant::standing();
    let full = only.is_some();
    let wants = |name: &str| only.is_none() || only == Some(name);
    let mut attention: Vec<String> = Vec::new();
    let mut failed_units: Vec<String> = Vec::new();
    if only.is_none() || only == Some("roots") {
        if let Some(cut) = unfinished(caller).filter(|cut| cut["state"] != "running") {
            attention.push(format!(
                "A system change ({}) was cut off, by a power cut or a crash. `recover` finishes or undoes it.",
                word(&text_of(&cut, "operation"), 80)
            ));
        }
    }

    let mut found: Vec<(&str, &str, Found)> = Vec::new();
    if only.is_none() {
        let about = read(caller, "system.about", json!({})).map_err(why);
        found.push(("system", "System", about.map(|about| about_part(&about, &mut failed_units))));
    }
    if wants("roots") {
        found.push(("roots", "Roots", roots_part(caller, &standing, full, &mut attention)));
    }
    if wants("release") {
        found.push(("release", "Release", release_part(caller, full, &mut attention)));
    }
    if wants("boot") {
        found.push(("boot", "Boot", boot_part(caller, &standing, full, &mut attention)));
    }
    if wants("services") {
        found.push(("services", "Services", services_part(caller, full, &mut failed_units)));
    }
    if wants("disks") {
        found.push(("disks", "Disks", disks_part(caller, full, &mut attention)));
    }
    if wants("network") {
        found.push(("network", "Network", network_part(caller, &standing, full)));
    }
    failed_units.sort();
    failed_units.dedup();
    if !failed_units.is_empty() {
        let shown: Vec<String> = failed_units.iter().take(12).map(|unit| word(unit, 80)).collect();
        attention.insert(
            0,
            format!(
                "{} failed: {}{}. `logs` with `service` says why.",
                if failed_units.len() == 1 { "One service".to_string() } else { format!("{} services", failed_units.len()) },
                shown.join(", "),
                if failed_units.len() > 12 { " and more" } else { "" }
            ),
        );
    }

    let mut doc = Doc::new();
    for line in standing_lines(&standing) {
        doc.line(line);
    }
    let unread = found.iter().any(|(_, _, part)| part.is_err());
    if attention.is_empty() {
        doc.line(if unread { "Nothing that could be read needs attention." } else { "Nothing needs attention." });
    } else {
        doc.line("Needs attention:");
        for item in &attention {
            doc.line(format!("- {item}"));
        }
    }
    let mut parts = Map::new();
    let mut data = Value::Null;
    for (name, title, part) in found {
        match part {
            Ok(part) => {
                doc.line(format!("{title}:"));
                for line in &part.lines {
                    doc.line(format!("- {line}"));
                }
                parts.insert(name.to_string(), json!(part.lines));
                if full {
                    data = part.data;
                }
            }
            Err(why) => {
                doc.line(format!("{title}: could not be read. {why}"));
                parts.insert(name.to_string(), json!({"unreadable": why}));
            }
        }
    }
    let mut structured = json!({
        "level": standing.level.to_string(),
        "until": standing.until,
        "free_sudo": standing.free_sudo,
        "attention": attention,
        "parts": parts,
    });
    if full {
        structured["data"] = data;
    }
    reply(doc, structured)
}

/// The first lines: what this agent may change, and how long.
fn standing_lines(standing: &Standing) -> Vec<String> {
    let mut lines = Vec::new();
    let account = account_name();
    let until = match standing.until {
        Some(until) => format!("until {}", grant::moment(until)),
        None => "until the person takes the grant back".to_string(),
    };
    lines.push(match (standing.level, &standing.why) {
        (Level::Prepare, _) => format!(
            "This agent (account {account}) has the level `prepare`, {until}: it may read the system and prepare the spare root. {}",
            Level::Change.way_on()
        ),
        (Level::Change, _) => format!(
            "This agent (account {account}) has the level `change`, {until}: it may read and change this system. What changes the running system asks the person each time."
        ),
        (_, Some(why)) => format!(
            "This agent (account {account}) may read the system, and change this account's own software after the person says yes. It may change nothing else. {why}{}",
            // With two roots the level named is the smaller of the two.
            if grant::least() == Level::Prepare && !standing.other_program {
                grant::naming_this(" To start that root, and for services, the firewall, settings and a restart: `sudo recmcp allow change`.")
            } else {
                String::new()
            }
        ),
        (_, None) => format!("This agent (account {account}) may read the system and change nothing else."),
    });
    if standing.free_sudo {
        lines.push("This account can do anything as root without a password, so no level limits it: what is said above is what this server allows, not what its programs can do.".to_string());
    }
    lines
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

fn elapsed(seconds: u64) -> String {
    match seconds {
        0..=119 => format!("{seconds} seconds"),
        120..=7199 => format!("{} minutes", seconds / 60),
        7200..=172_799 => format!("{} hours", seconds / 3600),
        _ => format!("{} days", seconds / 86_400),
    }
}

fn about_part(about: &Value, failed: &mut Vec<String>) -> Part {
    failed.extend(texts_of(about, "failed"));
    let os = &about["os"];
    let load: Vec<String> = about["load"].as_array().into_iter().flatten().map(|each| format!("{:.2}", each.as_f64().unwrap_or(0.0))).collect();
    let (total, available) = (about["memory"]["total"].as_u64().unwrap_or(0), about["memory"]["available"].as_u64().unwrap_or(0));
    let mut lines = vec![
        format!(
            "{}: {} {}, kernel {}.",
            word(text(about, "host"), 60),
            word(text(os, "name"), 60),
            word(text(os, "version"), 40),
            word(text(about, "kernel"), 60)
        ),
        format!(
            "Up {}, {} processors, load {}, memory {} free of {}.",
            elapsed(about["uptime_secs"].as_u64().unwrap_or(0)),
            about["cpus"].as_u64().unwrap_or(0),
            load.join(" "),
            bytes_words(available),
            bytes_words(total)
        ),
    ];
    if about["swap"]["total"].as_u64().unwrap_or(0) > 0 {
        lines.push(format!(
            "Swap: {} free of {}.",
            bytes_words(about["swap"]["free"].as_u64().unwrap_or(0)),
            bytes_words(about["swap"]["total"].as_u64().unwrap_or(0))
        ));
    }
    Part { lines, data: about.clone() }
}

fn roots_part(caller: &Caller, standing: &Standing, full: bool, attention: &mut Vec<String>) -> Found {
    if grant::roots().map_err(|why| format!("{why}."))? == Roots::One {
        return Ok(Part {
            lines: vec!["This computer has one root, so there is no spare one: `install`, `update` and `remove` with `for` `everyone` change the running system at once, with the level `change` and after the person says yes. `prepare_root` with `what` `update` installs the newest release into the running system, also with `change` and after the person says yes. `start_root` and `undo_settings` are for computers with two.".to_string()],
            data: Value::Null,
        });
    }
    let s = match status(caller, standing) {
        Ok(s) => s,
        Err(why) => {
            // A look-level account cannot read the private ESP, so recab
            // status may be unreadable. The journal still says when a root
            // did not start well; `system` tells what it can read truthfully.
            if let Some(fell) = crate::events::fell_back(&super::context(caller)) {
                let root = super::plain_word(fell["root"].as_str().unwrap_or("?"), 20);
                let back_to = super::plain_word(fell["back_to"].as_str().unwrap_or("?"), 20);
                let how = if fell["how"] == "restarted" {
                    "its start did not finish"
                } else {
                    "a service failed there that had worked on the other root"
                };
                let at = text_of(&fell, "found_at");
                attention.push(format!(
                    "Root {root} was started and did not start well, at {at}: {how}. The computer went back, and root {back_to} runs now."
                ));
            }
            return Err(why);
        }
    };
    let plain = |key: &str| super::plain_word(text(&s, key), 20);
    let (booted, other, default, once) = (plain("booted"), plain("other"), plain("boot_default"), plain("next_boot_once"));
    let starts = if once.is_empty() { default.clone() } else { once.clone() };
    let startup = text(&s, "startup");
    let not_default = s["booted_is_default"].as_bool() == Some(false);
    let mut lines = vec![format!(
        "Running: root {booted}{}. Spare: root {other}.",
        if not_default { ", which is not the boot default" } else { "" }
    )];
    lines.push(if starts.is_empty() {
        "Neither root is the boot default.".to_string()
    } else if once.is_empty() {
        format!("The next start goes into root {starts}.")
    } else {
        format!("The next start goes into root {once}, once.")
    });
    let there = Spare::read(caller, &s);
    let mut spare = Vec::new();
    if let Some(holds) = there.holds() {
        spare.push(format!("holds {holds}"));
    }
    spare.push(match s["other_mount"].as_str() {
        Some(mount) => format!("mounted at {}", word(mount, 80)),
        None => "not mounted".to_string(),
    });
    if s["other_changed"].as_bool() == Some(true) {
        spare.push("changed by hand since recab or Recipe last wrote it".to_string());
    }
    if s["other_bootable"].as_bool() == Some(false) {
        spare.push("cannot be started: a copy into it did not finish".to_string());
    } else if s["other_healthy"].as_bool() == Some(false) {
        spare.push("should not be started: its checks found a problem".to_string());
    }
    if s["other_writing"]["since"].is_string() {
        spare.push("a Recipe write into it is not recorded as finished: it is still running, or it was interrupted".to_string());
    }
    lines.push(format!("Root {other}: {}.", spare.join("; ")));
    let relation = text(&s, "relation");
    lines.push(relation_words(relation, &booted, &other));
    for root in [&booted, &other] {
        let own = changes_in(&s["changes"], root);
        if !own.is_empty() {
            lines.push(format!("Only in root {root}:\n{}", listed(&own, if full { 20 } else { 5 }).trim_end()));
        }
    }
    if let Some(note) = s["relation_note"].as_str() {
        lines.push(format!("recab says: {}", word(note, 300)));
    }
    if s["by_hand_checked"].as_bool() == Some(false) {
        lines.push("Files changed by hand were not looked for since the last start or write: `root_changes` looks.".to_string());
    }
    lines.push(match s["copy_when"]["days"].as_u64() {
        Some(days) => format!("The spare root is copied again {days} days after it falls behind (`copy_when` sets this)."),
        None => "The spare root is copied again right before the next change of a program, when it is only behind (`copy_when` sets this).".to_string(),
    });
    if full {
        for problem in texts_of(&s, "other_problems") {
            lines.push(format!("Problem found in root {other}: {}", word(&problem, 200)));
        }
        if let Some(recorded) = s["other_recorded"].as_str() {
            lines.push(format!("What root {other} holds was recorded {}.", word(recorded, 40)));
        }
    }
    let failures = texts_of(&s, "new_failures").iter().map(|name| word(name, 60)).collect::<Vec<_>>().join(", ");
    match startup {
        "held_back" => {
            let back = if default.is_empty() || default == booted { other.clone() } else { default.clone() };
            attention.push(format!(
                "Root {booted} is running and is not kept{}. The next start goes back to root {back}. `start_root` with `what` `keep` keeps it, after the person says yes.",
                if failures.is_empty() { ": a service failed that worked on the other root".to_string() } else { format!(": {failures} failed, which worked on the other root") }
            ));
        }
        "starting" => attention.push(format!("Root {booted} is still starting. It becomes the boot default when it has finished without a new failure.")),
        "restarting" => attention.push(format!("Root {booted} did not finish starting, so the computer restarts into the boot default.")),
        "inconclusive" => attention.push(format!("It could not be told whether root {booted} finished starting.")),
        _ if not_default => attention.push(format!(
            "Root {booted} is running and is not the boot default.{}",
            if starts.is_empty() { String::new() } else { format!(" The next start goes into root {starts}.") }
        )),
        _ => {}
    }
    if s["other_bootable"].as_bool() == Some(false) {
        attention.push(format!("Root {other} cannot be started: a copy into it did not finish. `prepare_root` with `what` `copy` makes it again."));
    } else if s["other_healthy"].as_bool() == Some(false) {
        attention.push(format!("Root {other} should not be started: its checks found a problem. `system` with `part` `roots` names it."));
    }
    if !starts.is_empty() && starts != booted && !not_default {
        attention.push(format!(
            "A restart is due: the next start goes into root {starts}{}, which holds {}. `restart` does it, after the person says yes.",
            if once.is_empty() { "" } else { ", once" },
            there.holds().unwrap_or_else(|| "something else than the running system".to_string())
        ));
    } else if let (Some(holds), None, "update") = (there.holds(), there.went_back(), text(&s, "other_holds")) {
        attention.push(format!("Root {other} holds {holds}. The next start does not go into it. `start_root` with `what` `next` picks it."));
    }
    if let Some(went_back) = there.went_back() {
        attention.push(format!(
            "{} Root {other} still holds {}. `logs` with `service` `recab-started` and `time` `{}` says what recab found.",
            went_back.told,
            there.what(),
            went_back.at
        ));
    }
    if s["settings_set_aside"]["fstab"].is_string() {
        attention.push("A change to /etc/fstab was set aside at a start: mounts belong to the root on a system with two. `recab` says where it is.".to_string());
    }
    Ok(Part { lines, data: s })
}

/// A time of the form `2026-12-15T10:20:30Z`, as Unix seconds.
pub(crate) fn rfc3339(text: &str) -> Option<u64> {
    let (date, rest) = text.split_once('T')?;
    let mut day = date.split('-').map(|part| part.parse::<i32>().ok());
    let (year, month, mday) = (day.next()??, day.next()??, day.next()??);
    let end = rest.find(['Z', '+', '-']).unwrap_or(rest.len());
    let (clock, zone) = rest.split_at(end);
    let mut time = clock.split(':');
    let hour: i32 = time.next()?.parse().ok()?;
    let minute: i32 = time.next()?.parse().ok()?;
    let second: i32 = time.next().and_then(|second| second.split('.').next()).unwrap_or("0").parse().ok()?;
    let offset: i64 = match zone {
        "" | "Z" => 0,
        zone => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let (h, m) = zone[1..].split_once(':')?;
            sign * (h.parse::<i64>().ok()? * 3600 + m.parse::<i64>().ok()? * 60)
        }
    };
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    parts.tm_year = year - 1900;
    parts.tm_mon = month - 1;
    parts.tm_mday = mday;
    parts.tm_hour = hour;
    parts.tm_min = minute;
    parts.tm_sec = second;
    let seconds = unsafe { libc::timegm(&mut parts) };
    u64::try_from(seconds - offset).ok()
}

/// The release the daily check found, out of what `release.known` says, when it
/// is newer than the installed one, or is that one and only partly installed.
pub(crate) fn newer_release(known: &Value) -> Option<&Value> {
    let available = &known["check"]["available"];
    let installed = known["installed"]["serial"].as_u64().unwrap_or(0);
    let old = installed > 0 && available["serial"].as_u64().unwrap_or(0) <= installed && texts_of(available, "unfinished").is_empty();
    (available.is_object() && !old).then_some(available)
}

fn release_part(caller: &Caller, full: bool, attention: &mut Vec<String>) -> Found {
    // What the system already knows: nothing here asks the network.
    let known = read(caller, "release.known", json!({})).map_err(why)?;
    let installed = &known["installed"];
    let os = word(text(installed, "os"), 60);
    let version = word(text(installed, "version"), 40);
    let mut lines = Vec::new();
    lines.push(if version.is_empty() {
        "The release this system was built from is not known.".to_string()
    } else {
        format!("Installed: {os} {version}{}.", if text(installed, "date").is_empty() { String::new() } else { format!(", of {}", word(text(installed, "date"), 20)) })
    });
    let Some(check) = known["check"].as_object() else {
        lines.push("No daily check has written an answer yet, so it is not known whether a newer release exists. The person can ask the update channel now: `recupdate check`.".to_string());
        return Ok(Part { lines, data: known });
    };
    let check = Value::Object(check.clone());
    let age = match check["checked_at"].as_str().and_then(rfc3339) {
        Some(at) if at <= unix_secs() => format!("{} ago", elapsed(unix_secs() - at)),
        _ => format!("at {}", word(text(&check, "checked_at"), 40)),
    };
    if let Some(available) = newer_release(&known) {
        let unfinished = texts_of(available, "unfinished");
        let newest = word(text(available, "version"), 40);
        lines.push(format!("Newest known: {newest}{}.", if text(available, "date").is_empty() { String::new() } else { format!(", of {}", word(text(available, "date"), 20)) }));
        attention.push(if grant::roots() == Ok(Roots::One) {
            format!("A newer release is known: {newest}. `prepare_root` with `what` `update` installs it into the running system, after the person says yes.")
        } else if unfinished.is_empty() {
            format!("A newer release is known: {newest}. `prepare_root` with `what` `update` installs it into the spare root.")
        } else {
            format!("Release {newest} is partly installed. `prepare_root` with `what` `update` finishes it in the spare root.")
        });
        if full {
            let notes = text(available, "notes");
            if !notes.is_empty() {
                lines.push(format!("What is new: {}", word(notes, 400)));
            }
            if let Some(bytes) = available["download_bytes"].as_u64().filter(|bytes| *bytes > 0) {
                lines.push(format!("Download: {}.", bytes_words(bytes)));
            }
        }
    } else {
        lines.push("The daily check found nothing newer.".to_string());
    }
    lines.push(format!(
        "That check was made {age}{}. This is what the system knew; it asked nobody. `recupdate check` in a terminal asks the update channel now.",
        if check["automatic"].as_bool() == Some(false) { ", and automatic checks are off" } else { "" }
    ));
    Ok(Part { lines, data: known })
}

/// recboot's answer: what the loader on the EFI system partition is, whether
/// Secure Boot is on and whether the system's key is enrolled. Where this
/// account may not read the partition and has a grant, root's helper reads it.
fn boot_status(caller: &Caller, standing: &Standing) -> Result<Value, String> {
    // recboot up to 0.3.0 ends with 1, and not 13, when it may not read the
    // partition.
    let own = read(caller, "recboot.status", json!({})).map_err(|mut stop| {
        if let Stop::Failed(failure) = &mut stop {
            if failure.code == Some(1) && failure.text.ends_with("Permission denied (os error 13)") {
                failure.kind = FailureKind::NeedsAdmin;
            }
        }
        stop
    });
    match own {
        Ok(answer) => Ok(answer),
        Err(Stop::Failed(failure)) if failure.kind == FailureKind::NeedsAdmin && standing.level >= Level::Prepare => {
            helper::read("recboot.status").map_err(|failure| super::sentence(&failure.text, 300))
        }
        Err(Stop::Failed(failure)) if failure.kind == FailureKind::NeedsAdmin => Err(format!(
            "{} {}",
            super::sentence(&failure.text, 200),
            standing.why.clone().unwrap_or_default()
        )),
        Err(other) => Err(why(other)),
    }
}

/// Whether a loader version is newer than another: runs of digits compare as
/// numbers, the rest as text (`262.1-1.fc45`).
fn version_newer(new: &str, old: &str) -> bool {
    let runs = |text: &str| -> Vec<String> {
        let mut runs: Vec<String> = Vec::new();
        for each in text.chars() {
            if !each.is_ascii_alphanumeric() {
                runs.push(String::new());
                continue;
            }
            match runs.last_mut() {
                Some(run) if !run.is_empty() && run.starts_with(|first: char| first.is_ascii_digit()) == each.is_ascii_digit() => run.push(each),
                _ => runs.push(each.to_string()),
            }
        }
        runs.retain(|run| !run.is_empty());
        runs
    };
    let (new, old) = (runs(new), runs(old));
    for (a, b) in new.iter().zip(&old) {
        let order = match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            _ => a.cmp(b),
        };
        if order != std::cmp::Ordering::Equal {
            return order == std::cmp::Ordering::Greater;
        }
    }
    new.len() > old.len()
}

fn boot_part(caller: &Caller, standing: &Standing, full: bool, attention: &mut Vec<String>) -> Found {
    // A computer without recboot, or one started without UEFI, says so here and
    // fails nothing else.
    let s = boot_status(caller, standing).map_err(|why| format!("recboot could not be asked, so the loader and Secure Boot are not known: {why}"))?;
    let shown = |key: &str, most: usize| word(text(&s, key), most);
    let mut lines = vec![format!("EFI system partition: {}.", shown("esp", 80))];
    for warning in texts_of(&s, "esp_warnings") {
        lines.push(format!("Warning about it: {}", word(&warning, 200)));
        attention.push(format!("recboot warns about the EFI system partition: {}", word(&warning, 200)));
    }
    let version = |key: &str| s[key].as_str().map(|each| word(each, 40)).unwrap_or_else(|| "none".to_string());
    lines.push(format!(
        "Loader {}, version {}; this root has version {}. Fallback loader: {}.",
        shown("loader", 80),
        version("loader_version"),
        version("root_version"),
        shown("fallback", 40)
    ));
    if let (Some(root), Some(loader)) = (s["root_version"].as_str(), s["loader_version"].as_str()) {
        if version_newer(root, loader) {
            attention.push(format!(
                "The root has a newer boot loader ({}) than the one on the EFI system partition ({}). `{}` updates it after the next start that proves good, or the person does it: `{}`.",
                word(root, 40),
                word(loader, 40),
                if host::init() == host::Init::Openrc { "recboot-refresh" } else { "recboot-refresh.service" },
                host::as_admin("recboot refresh")
            ));
        }
    }
    let (secure, mok) = (shown("secure_boot", 20), shown("mok", 20));
    lines.push(format!(
        "Secure Boot: {secure}. Key enrollment (MOK): {mok}. Kernel lockdown: {}.",
        s["lockdown"].as_str().map(|each| word(each, 20)).unwrap_or_else(|| "not known".to_string())
    ));
    if matches!(secure.as_str(), "on" | "setup-mode") && mok == "not-enrolled" {
        attention.push(format!(
            "Secure Boot is {}, and this system's key is not enrolled in the firmware (MOK): the firmware may refuse to start what is signed with it. The key is on the EFI system partition (`enroll-…-key.cer`) for the person to enroll at the computer. `{}` shows it.",
            if secure == "on" { "on" } else { "in setup mode" },
            host::as_admin("recboot status")
        ));
    }
    let entries = s["firmware_entries"].as_array().cloned().unwrap_or_default();
    let missing: Vec<String> = entries
        .iter()
        .filter(|entry| entry["file_exists"].as_bool() == Some(false))
        .map(|entry| format!("{} ({})", word(&text_of(entry, "number"), 20), word(&text_of(entry, "file"), 120)))
        .collect();
    lines.push(format!("{} firmware boot {} of this system.", entries.len(), if entries.len() == 1 { "entry" } else { "entries" }));
    if let Some(why) = s["firmware_writable"].as_str() {
        lines.push(format!("The firmware's entries cannot be written: {}", super::sentence(why, 200)));
    }
    if full {
        for entry in entries.iter().take(20) {
            lines.push(format!(
                "{}: {}, {}{}",
                word(&text_of(entry, "number"), 20),
                word(&text_of(entry, "description"), 80),
                word(&text_of(entry, "file"), 120),
                if entry["file_exists"].as_bool() == Some(false) { " (the file is missing)" } else { "" }
            ));
        }
        if let Some(previous) = s["previous_version"].as_str() {
            lines.push(format!("The loader before it, kept: version {}.", word(previous, 40)));
        }
    }
    if !missing.is_empty() {
        attention.push(format!(
            "A firmware boot entry points at a file that is not on the EFI system partition: {}. The computer may not start from it. The person can write the entries again: `{}`.",
            missing.join(", "),
            host::as_admin("recboot refresh")
        ));
    }
    Ok(Part { lines, data: s })
}

fn services_part(caller: &Caller, full: bool, failed: &mut Vec<String>) -> Found {
    let list = read(caller, "services.list", json!({})).map_err(why)?;
    if list["available"].as_bool() == Some(false) {
        return Err(super::sentence(&text_of(&list, "why"), 300));
    }
    let services: Vec<&Value> = list["services"].as_array().into_iter().flatten().collect();
    let by = |active: &str| services.iter().filter(|service| text(service, "active") == active).count();
    failed.extend(services.iter().filter(|service| text(service, "active") == "failed").map(|service| text(service, "unit").to_string()));
    let mut lines = vec![format!(
        "{} services: {} running, {} failed, {} not running.",
        services.len(),
        services.iter().filter(|service| text(service, "active") == "active" && text(service, "sub") == "running").count(),
        by("failed"),
        by("inactive")
    )];
    if full {
        for (shown, service) in services.iter().enumerate() {
            if shown == 120 {
                lines.push(format!("{} more are not listed.", services.len() - shown));
                break;
            }
            lines.push(format!(
                "{}: {}/{}, {}",
                word(text(service, "unit"), 80),
                word(text(service, "active"), 20),
                word(text(service, "sub"), 20),
                word(text(service, "enabled"), 20)
            ));
        }
    }
    Ok(Part { lines, data: list })
}

/// The file systems that are real disks, not what the system makes up.
pub(crate) fn real_disk(fs_type: &str) -> bool {
    !matches!(fs_type, "tmpfs" | "devtmpfs" | "ramfs" | "squashfs" | "erofs" | "iso9660" | "udf" | "overlay" | "efivarfs" | "proc" | "sysfs" | "cgroup2")
}

/// How full a file system is, as `df` says it: of what an ordinary account may
/// use, because the rest is kept for root.
pub(crate) fn percent(used: u64, free: u64) -> u64 {
    let room = used.saturating_add(free);
    if room == 0 { 0 } else { used.saturating_mul(100).div_ceil(room) }
}

/// How full it is, in percent, when that needs attention.
pub(crate) fn nearly_full(used: u64, free: u64) -> Option<u64> {
    Some(percent(used, free)).filter(|percent| *percent >= 90)
}

fn disks_part(caller: &Caller, full: bool, attention: &mut Vec<String>) -> Found {
    let disks = read(caller, "disks.read", json!({})).map_err(why)?;
    let mut lines = Vec::new();
    let mounts: Vec<&Value> = disks["mounts"].as_array().into_iter().flatten().filter(|mount| real_disk(text(mount, "type"))).collect();
    for mount in mounts.iter().take(if full { 60 } else { 8 }) {
        let (size, used, free) = (mount["size"].as_u64().unwrap_or(0), mount["used"].as_u64().unwrap_or(0), mount["free"].as_u64().unwrap_or(0));
        lines.push(format!(
            "{} ({}): {} of {} used, {} free",
            word(text(mount, "target"), 80),
            word(text(mount, "type"), 20),
            bytes_words(used),
            bytes_words(size),
            bytes_words(free)
        ));
        if let Some(percent) = nearly_full(used, free) {
            attention.push(format!("{} is {percent}% full, with {} free.", word(text(mount, "target"), 80), bytes_words(free)));
        }
    }
    if mounts.len() > 8 && !full {
        lines.push(format!("{} more mounts: `system` with `part` `disks` lists them.", mounts.len() - 8));
    }
    if full {
        fn walk(devices: &Value, depth: usize, lines: &mut Vec<String>) {
            for device in devices.as_array().into_iter().flatten() {
                if lines.len() >= 80 {
                    return;
                }
                let shown = |key: &str| match &device[key] {
                    Value::String(text) => word(text, 60),
                    Value::Number(number) => number.to_string(),
                    _ => String::new(),
                };
                let fields: Vec<String> = ["type", "size", "fstype", "model"].iter().map(|key| shown(key)).filter(|each| !each.is_empty()).collect();
                lines.push(format!("{}{}: {}", "  ".repeat(depth), shown("name"), fields.join(", ")));
                walk(&device["children"], depth + 1, lines);
            }
        }
        walk(&disks["disks"], 0, &mut lines);
    }
    if let Some(why) = disks["why"].as_str() {
        lines.push(format!("The disks could not be listed: {}", super::sentence(why, 200)));
    }
    Ok(Part { lines, data: disks })
}

/// The network and the firewall. Where the firewall does not tell this account
/// what it lets in and the grant covers the firewall, root's helper reads it.
pub(super) fn network(caller: &Caller, standing: &Standing) -> Result<Value, Stop> {
    let own = read(caller, "network.read", json!({}))?;
    if own["firewall"]["available"].as_bool() == Some(false) && standing.level >= Level::Change {
        return Ok(helper::read("network.read").unwrap_or(own));
    }
    Ok(own)
}

fn network_part(caller: &Caller, standing: &Standing, full: bool) -> Found {
    let network = network(caller, standing).map_err(why)?;
    let mut lines = Vec::new();
    let links = network["links"].as_array().cloned().unwrap_or_default();
    for link in links.iter().filter(|link| full || text(link, "name") != "lo").take(if full { 40 } else { 6 }) {
        lines.push(format!(
            "{}: {}{}",
            word(text(link, "name"), 30),
            word(text(link, "state"), 20),
            match texts_of(link, "addresses") {
                list if list.is_empty() => String::new(),
                list => format!(", {}", list.iter().take(4).map(|address| word(address, 60)).collect::<Vec<_>>().join(" "))
            }
        ));
    }
    match network["gateway"].as_str() {
        Some(gateway) => lines.push(format!("Gateway: {}.", word(gateway, 60))),
        None => lines.push(match network["links_why"].as_str() {
            Some(why) => format!("The links could not be read: {}", super::sentence(why, 200)),
            None => "There is no default route.".to_string(),
        }),
    }
    let firewall = &network["firewall"];
    if firewall["available"].as_bool() == Some(true) {
        let open: Vec<String> = firewall["open"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|entry| format!("{} ({})", word(text(entry, "name"), 40), texts_of(entry, "ports").join(" ")))
            .collect();
        lines.push(format!(
            "Firewall, zone {}: lets in {}.",
            word(text(firewall, "zone"), 40),
            if open.is_empty() { "nothing".to_string() } else { open.join(", ") }
        ));
    } else {
        let why = text(firewall, "why");
        lines.push(if why == crate::ops::system::FIREWALL_UNREAD {
            format!(
                "Firewall: {why} {}",
                if standing.level >= Level::Change {
                    "Root's helper could not read them either.".to_string()
                } else {
                    grant::naming_this("With the level `change` (`sudo recmcp allow change`) root's helper reads them for this account; so does an active session at this computer.")
                }
            )
        } else {
            format!("Firewall: {}", super::sentence(why, 200))
        });
    }
    Ok(Part { lines, data: network })
}

// ------------------------------------------------------------------------- logs

/// `YYYY-MM-DD HH:MM:SS`, as this computer's clock shows `seconds`.
fn clock(seconds: u64) -> String {
    let mut text = [0u8; 32];
    let length = unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&(seconds as libc::time_t), &mut parts).is_null() {
            return format!("second {seconds}");
        }
        libc::strftime(text.as_mut_ptr().cast(), text.len(), c"%F %T".as_ptr(), &parts)
    };
    String::from_utf8_lossy(&text[..length]).into_owned()
}

pub(super) fn logs(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "logs", &["service", "time", "importance", "text"])?;
    let mut asked = Map::new();
    for (key, name) in [("unit", "service"), ("since", "time"), ("text", "text")] {
        if let Some(value) = a.text(name)? {
            asked.insert(key.to_string(), json!(value));
        }
    }
    if let Some(importance) = a.number("importance", 0, 7)? {
        asked.insert("priority".to_string(), json!(importance));
    }
    let answer = read(caller, "logs.read", Value::Object(asked))?;
    let mut doc = Doc::new();
    if answer["available"].as_bool() == Some(false) {
        doc.line(format!("The logs could not be read: {}", super::sentence(&text_of(&answer, "why"), 300)));
        return reply(doc, json!({"lines": 0, "partial": false}));
    }
    let lines = answer["lines"].as_array().cloned().unwrap_or_default();
    let partial = answer["partial"].as_bool() == Some(true);
    // What recmcp itself says of this log, outside the strangers' text.
    let note = answer["note"].as_str();
    if let Some(note) = note {
        doc.line(super::sentence(note, 600));
    }
    if lines.is_empty() {
        doc.line("No log line matches. Widen `time`, lower `importance` or leave `service` or `text` out.");
        return reply(doc, json!({"lines": 0, "partial": partial}));
    }
    // The newest that fit; the lines are strangers' text.
    const ROOM: usize = 8_000;
    let mut block = String::new();
    let mut shown = 0;
    for line in lines.iter().rev() {
        let one = format!(
            "{} {} p{} {}\n",
            clock(line["at"].as_u64().unwrap_or(0)),
            word(line["unit"].as_str().unwrap_or("-"), 60),
            line["priority"].as_u64().unwrap_or(6),
            word(text(line, "text"), 400)
        );
        if block.len() + one.len() > ROOM {
            break;
        }
        block.insert_str(0, &one);
        shown += 1;
    }
    doc.line(format!(
        "{} log line{}, oldest first{}.{}",
        lines.len(),
        if lines.len() == 1 { "" } else { "s" },
        if shown < lines.len() { format!("; the newest {shown} are shown") } else { String::new() },
        // With a note, `partial` is not about this account: the note says what.
        if partial && note.is_none() { " This account sees less than root sees: some lines may be missing." } else { "" }
    ));
    doc.quoted("the logs of this system", &block, ROOM);
    if shown < lines.len() || lines.len() >= 200 {
        doc.line("There may be more. Narrow it with `time`, `service`, `importance` or `text`.");
    }
    reply(doc, json!({"lines": lines.len(), "shown": shown, "partial": partial}))
}
