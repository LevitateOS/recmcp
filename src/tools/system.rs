//! The tools of a full system: what the computer is and what needs attention
//! (`system`), its logs, the spare root (`prepare_root`), and software for
//! everyone, which goes into the spare root, or into the running one where there
//! is no other. Behind the feature `system`.
//!
//! A change here needs the grant of the account ([`crate::grant`]) and goes
//! through root's helper; the tools say that before anything else, and name
//! the command the person can type where there is none.

use super::spare::Spare;
use crate::disks::{nearly_full, real_disk};
use super::{
    account_name, args, bad, bytes_words, go, nothing_reply, op_named, read, refused, reply, text_of, texts_of, word,
    world_for, Caller, Doc, Out, Plan, Verb,
};
use crate::ask::{ConfirmedBy, Question, Stop};
use crate::grant::{self, Level, Roots, Standing};
use crate::helper;
use crate::host;
use crate::ops::{self, Op};
use crate::release::{Channel, Computer};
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
        let version = super::programs_in(&installed, super::Root::Changed)?
            .into_iter()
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
    // Recipe takes no approval with `--system`, so the facts are not tied to
    // what runs.
    const AS_IT_STANDS: &str = "Recipe takes the recipe as it stands when the install starts.";
    super::fetch_question(verb, &whole, &facts, named, &new, &format!("{command}\n{NO_WAY_BACK}\n{AS_IT_STANDS}"))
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

/// The spare root by name, where Recipe judged it, and the programs of which
/// the running root has another version than it.
fn judged(caller: &Caller, updates: &Value, names: &[String]) -> Result<(Option<String>, Vec<String>), Stop> {
    let Some(root) = updates["root_name"].as_str().map(|root| super::plain_word(root, 2)) else {
        return Ok((None, Vec::new()));
    };
    let installed = read(caller, "recipe.installed", json!({"place": "everyone"}))?;
    let running = super::programs_in(&installed, super::Root::Running)?;
    let differ = super::programs_in(&installed, super::Root::Changed)?
        .into_iter()
        .filter(|package| names.is_empty() || names.iter().any(|name| name.rsplit(':').next() == package["name"].as_str()))
        .filter_map(|package| {
            let other = running.iter().find(|each| each["name"] == package["name"])?;
            (other["version"] != package["version"]).then(|| {
                format!(
                    "{} {} runs, root {root} has {}",
                    word(&text_of(package, "name"), 80),
                    word(&text_of(other, "version"), 40),
                    word(&text_of(package, "version"), 40)
                )
            })
        })
        .collect();
    Ok((Some(root), differ))
}

pub(super) fn update_everyone(caller: &Caller, names: Vec<String>) -> Out {
    let updates = read(caller, "recipe.updates", json!({"place": "everyone"}))?;
    let waiting: Vec<String> = updates["updates"].as_array().into_iter().flatten().map(|update| text_of(update, "name")).collect();
    let mut left_out: Vec<Value> = Vec::new();
    let mut chosen: Vec<String> = Vec::new();
    // Only asked for where something is left out or there is nothing to do.
    let mut there = None;
    if names.is_empty() {
        chosen = waiting;
    } else {
        for name in &names {
            let plain = name.rsplit(':').next().unwrap_or(name);
            if waiting.iter().any(|each| each == plain) {
                chosen.push(plain.to_string());
            } else {
                if there.is_none() {
                    let installed = read(caller, "recipe.installed", json!({"place": "everyone"}))?;
                    there = Some(super::programs_in(&installed, super::Root::Changed)?.into_iter().map(|package| text_of(package, "name")).collect::<Vec<_>>());
                }
                let why = if there.iter().flatten().any(|each| each == plain) {
                    "It has no update: its recipe is as new as what is installed where changes go."
                } else {
                    "It is not installed for everyone where changes go."
                };
                left_out.push(json!({"name": plain, "why": why}));
            }
        }
    }
    chosen.sort();
    chosen.dedup();
    if chosen.is_empty() {
        let op = op_named(caller, "recipe.update")?;
        let mut nothing = if left_out.is_empty() {
            "Nothing to update: every program of the system is as new as its recipe.".to_string()
        } else {
            "Nothing was updated, and nobody was asked.".to_string()
        };
        let (root, differ) = judged(caller, &updates, &names)?;
        if let Some(root) = root {
            nothing.push_str(&format!(" This was judged by root {root}, the spare one, where changes go."));
            if !differ.is_empty() {
                nothing.push_str(&format!(
                    " {}. What root {root} has is active once the computer has started into it (`start_root`, `restart`).",
                    differ.join("; ")
                ));
            }
        }
        return nothing_reply(&Plan {
            op,
            args: json!({}),
            question: None,
            approvals: Vec::new(),
            programs: Vec::new(),
            nothing: Some(nothing),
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
    let programs = super::programs_in(&installed, super::Root::Changed)?;
    let found = programs.iter().find(|package| text_of(package, "name") == plain);
    if found.is_some_and(|package| package["part_of_system"].as_bool() == Some(true)) {
        return Err(refused(format!(
            "`{}` is part of this system and is not removed; an update replaces it. Nothing was changed.",
            word(&plain, 80)
        )));
    }
    if found.is_none() {
        return Err(refused(format!(
            "`{}` is not installed for everyone{}, so there is nothing to remove. `installed` with `for` `everyone` lists what is.",
            word(&plain, 80),
            if grant::roots() == Ok(Roots::Two) { " in the spare root, where changes go" } else { "" }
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
    let a = args(arguments, "prepare_root", &["what", "yes", "take_a", "take_b", "fresh", "reinstall", "allow_no_unlock"])?;
    let (yes, fresh, reinstall) = (a.flag("yes")?, a.flag("fresh")?, a.flag("reinstall")?);
    let no_unlock = a.flag("allow_no_unlock")?;
    let take = takes(arguments)?;
    if fresh && !take.is_empty() {
        return Err(bad("`fresh` does not go with `take_a` or `take_b`."));
    }
    if grant::roots() == Ok(Roots::One) {
        if yes || fresh || !take.is_empty() {
            return Err(refused("Nothing was changed: `yes`, `fresh`, `take_a` and `take_b` are about the spare root, and this computer has one root."));
        }
        return one_root(caller, a.need("what")?, reinstall, no_unlock);
    }
    let (name, title) = match a.need("what")? {
        "copy" | "merge" if reinstall => return Err(bad("`reinstall` goes with `what` `update`.")),
        "copy" | "merge" if no_unlock => return Err(bad("`allow_no_unlock` goes with `what` `update`.")),
        "merge" | "update" if yes => return Err(bad("`yes` goes with `what` `copy`.")),
        "merge" if fresh => return Err(bad("`fresh` goes with `what` `copy` or `update`.")),
        "copy" if !take.is_empty() => return Err(bad("`take_a` and `take_b` go with `what` `merge` or `update`: an exact copy keeps nothing of the spare root.")),
        "copy" => ("recab.copy", "Copying the running root to the spare root."),
        "merge" => ("recab.merge", "Copying the running root to the spare root, which keeps its own changes."),
        "update" => ("recab.update", if reinstall { "Installing the release again into the spare root." } else { "Installing the newest release into the spare root." }),
        _ => return Err(bad("`what` is `copy`, `merge` or `update`.")),
    };
    let mut change = Map::new();
    for (key, root) in [("take_a", "A"), ("take_b", "B")] {
        let ids: Vec<&str> = take.iter().filter(|(each, _)| each == root).map(|(_, id)| id.as_str()).collect();
        if !ids.is_empty() {
            change.insert(key.to_string(), json!(ids));
        }
    }
    for (key, set) in [("yes", yes), ("reinstall", reinstall), ("fresh", fresh), ("allow_no_unlock", no_unlock)] {
        if set {
            change.insert(key.to_string(), json!(true));
        }
    }
    let op = op_named(caller, name)?;
    let change = Value::Object(change);
    let checked = ops::check(op, &change, caller.side.by())?;
    if no_unlock {
        return Err(refused(without_unlock(caller, &checked.args())));
    }
    helper::may(op, &checked.args())?;
    if name == "recab.copy" {
        if !yes && !fresh {
            not_agreed(caller)?;
        }
    } else if !fresh {
        open_clashes(caller, &take)?;
    }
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
        "recab.copy" | "recab.merge" => "The spare root has the running system only when the run has finished; if it is cut off, the same call finishes it. The running system stays as it is, and the spare root starts only if somebody chooses it, with `start_root`.",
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
fn one_root(caller: &Caller, what: &str, reinstall: bool, no_unlock: bool) -> Out {
    match what {
        "copy" | "merge" => {
            return Err(refused(
                "Nothing was changed: this computer has one root, so there is no spare root to copy into. `install`, `update` and `remove` with `for` `everyone` change the running system.",
            ))
        }
        "update" => {}
        _ => return Err(bad("`what` is `copy`, `merge` or `update`.")),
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
        (false, _) if known.as_ref().is_some_and(|known| Computer::of(&known["check"]).cut_off()) => text.push_str(&format!(
            "The update to release {} stopped part of the way; it is finished.\n",
            known.as_ref().map(|known| word(&text_of(&known["check"]["interrupted"], "version"), 40)).unwrap_or_default()
        )),
        (false, Some(available)) => text.push_str(&format!(
            "The newest release found: {} (serial {}){}.\n",
            word(&text_of(available, "version"), 40),
            available["serial"].as_u64().unwrap_or(0),
            if text_of(available, "date").is_empty() { String::new() } else { format!(", of {}", word(&text_of(available, "date"), 20)) }
        )),
        (false, None) => text.push_str(&match known.as_ref().map(|known| &known["check"]) {
            Some(check) => format!("{} recupdate asks the update channel itself, and refuses when there is nothing newer.\n", crate::release::channel_for_agent(check)),
            None => "Whether a newer release exists is not known. recupdate asks the update channel itself.\n".to_string(),
        }),
    }
    text.push_str("All the system's software moves to that release, in the running system. This computer has one root, so there is no other one to go back to.\nThe release's kernel becomes the default boot entry. It takes effect at the next start, which `restart` does after the person says yes.\n");
    text.push_str(&format!("Command: {command}"));
    text
}

/// The refusal for `allow_no_unlock`: what it can leave behind, with the command
/// for the person.
fn without_unlock(caller: &Caller, args: &Value) -> String {
    let other = status(caller, &grant::standing())
        .map(|status| super::plain_word(&text_of(&status, "other"), 20))
        .unwrap_or_else(|_| "that is not running".to_string());
    let fresh = if args["fresh"].as_bool() == Some(true) {
        format!("It also throws away what root {other} had of its own.\n")
    } else {
        String::new()
    };
    format!(
        "Nothing was changed. The person does this themselves, in a terminal: `{}`.\nIt lets the release's initramfs go into root {other} of {} without the unlock step. On an encrypted installation that root will not start unless the person replaces its initramfs before it starts. This is for a person who will do that.\n{fresh}After the person has run it, read `system`.",
        crate::ask::in_terminal("recab.update", args),
        crate::mcp::system()
    )
}

// ----------------------------------------------------- the two roots' changes

/// How many clashes.
const CLASHES: usize = 20;

/// `take_a` and `take_b` of `prepare_root`: for each clash, the root whose side
/// stays.
fn takes(arguments: &Value) -> Result<Vec<(String, String)>, Stop> {
    let mut takes: Vec<(String, String)> = Vec::new();
    for (key, root) in [("take_a", "A"), ("take_b", "B")] {
        let wrong = || bad(format!("`{key}` is a list of ids, each `package:NAME`, `file:/PATH` or `root`."));
        let list = match &arguments[key] {
            Value::Null => continue,
            Value::Array(list) => list,
            _ => return Err(wrong()),
        };
        for id in list {
            let id = id.as_str().ok_or_else(wrong)?;
            if takes.iter().any(|(_, taken)| taken == id) {
                return Err(bad("`take_a` and `take_b` name one id twice."));
            }
            takes.push((root.to_string(), id.to_string()));
        }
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

/// A copy that erases something only the spare root has changes nothing without
/// `yes`: the list goes back. One that cannot be read is left to recab, which
/// refuses such a copy itself.
fn not_agreed(caller: &Caller) -> Result<(), Stop> {
    let Ok(loss) = root_read(caller, &grant::standing(), "recab.copy-loss") else {
        return Ok(());
    };
    let lost = match loss["unknown"].as_str() {
        Some(why) => format!("recab cannot tell what the spare root has of its own ({}), and all of it would go.", word(why, 300)),
        None => {
            let lines = changes_in(&loss["changes"], &text_of(&loss, "into"));
            if lines.is_empty() {
                return Ok(());
            }
            format!("the copy would erase what only the spare root has:\n{}", listed(&lines, CLASHES))
        }
    };
    Err(refused(format!(
        "Nothing was changed: {lost}\n`what` `merge` keeps it. If it can go, make the same call with `yes`."
    )))
}

/// A merge with a clash that has no answer yet changes nothing: the list goes
/// back, so that the person can be asked. A plan that cannot be read is left to
/// recab, which refuses such a clash itself.
fn open_clashes(caller: &Caller, take: &[(String, String)]) -> Result<(), Stop> {
    let Ok(plan) = root_read(caller, &grant::standing(), "recab.merge-plan") else {
        return Ok(());
    };
    let open: Vec<Value> = plan["clashes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|clash| !take.iter().any(|(_, id)| clash["id"].as_str() == Some(id)))
        .cloned()
        .collect();
    if open.is_empty() {
        return Ok(());
    }
    let whole = if open.iter().any(|clash| clash["id"] == "root") {
        let booted = super::plain_word(&text_of(&plan, "from"), 2);
        format!("`root` means recab cannot tell what the spare root has of its own: `take_{}` with `root` overwrites it.\n", booted.to_lowercase())
    } else {
        String::new()
    };
    Err(refused(format!(
        "Nothing was changed: both roots changed these differently, and only one side of each can stay:\n{}{whole}Ask the person which to keep (`root_changes` with `plan` true has the lines that differ), then make the same call with each id in `take_a` or `take_b`, after the root whose side stays.",
        listed(&clash_lines(&json!({"clashes": open})), CLASHES)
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
        root_read(caller, &standing, name).map_err(|why| refused(format!("Nothing was read: {why} It needs the level `prepare` (`{}`), or the person runs `{}`.", grant::this_as_admin("allow prepare"), host::as_admin("recab changes"))))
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
        Some("recipe") => { doc.line(format!("A change of a program into root {other} did not finish. The same change again finishes it.")); }
        Some(_) => { doc.line(format!("A copy or update into root {other} did not finish, so it is not whole. `prepare_root` with `what` `merge` finishes it, and `copy` makes it exactly the running root.")); }
        None => {}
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
    if with_plan && unfinished.is_some() {
        doc.line("No plan for a merge is made while one did not finish.");
    } else if with_plan {
        match root_read(caller, &standing, "recab.merge-plan") {
            Ok(answer) => plan = answer,
            Err(why) => {
                doc.line(format!("No plan for a merge could be read: {why}"));
            }
        }
    }
    if !plan.is_null() {
        let clashes = clash_lines(&plan);
        if clashes.is_empty() {
            doc.line("A merge would keep everything of both: nothing clashes. `prepare_root` with `what` `merge` does it.");
        } else {
            doc.line("A merge needs a side for each of these. Ask the person, then `prepare_root` with `what` `merge` and each id in `take_a` or `take_b`:");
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
        "both" => format!("Each has changes the other lacks: `prepare_root` with `what` `merge` brings root {booted}'s over and keeps root {other}'s own."),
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

/// One part of the answer: its lines.
type Found = Result<Vec<String>, String>;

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

    let mut found: Vec<(&str, Found)> = Vec::new();
    // The release serial of an update that waits in the spare root.
    let mut waiting: Option<u64> = None;
    if only.is_none() {
        let about = read(caller, "system.about", json!({})).map_err(why);
        found.push(("System", about.map(|about| about_part(&about, &mut failed_units))));
    }
    if wants("roots") {
        found.push(("Roots", roots_part(caller, &standing, full, &mut attention, &mut waiting)));
    }
    if wants("release") {
        if !wants("roots") && grant::roots() == Ok(Roots::Two) {
            waiting = status(caller, &standing).ok().and_then(|s| waiting_update(&s));
        }
        found.push(("Release", release_part(caller, full, waiting, &mut attention)));
    }
    if wants("boot") {
        found.push(("Boot", boot_part(caller, &standing, full, &mut attention)));
    }
    if wants("services") {
        found.push(("Services", services_part(caller, full, &mut failed_units, &mut attention)));
    }
    if wants("disks") {
        found.push(("Disks", disks_part(caller, full, &mut attention)));
    }
    if wants("network") {
        found.push(("Network", network_part(caller, &standing, full)));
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
    let unread: Vec<&str> = found.iter().filter(|(_, part)| part.is_err()).map(|(title, _)| *title).collect();
    if !unread.is_empty() {
        attention.push(format!("Not read, so nothing is known of it: {}. Why stands below.", unread.join(", ")));
    }
    if attention.is_empty() {
        doc.line("Nothing needs attention.");
    } else {
        doc.line("Needs attention:");
        for item in &attention {
            doc.line(format!("- {item}"));
        }
    }
    for (title, part) in found {
        match part {
            Ok(lines) => {
                doc.line(format!("{title}:"));
                for line in &lines {
                    doc.line(format!("- {line}"));
                }
            }
            Err(why) => {
                // Why this agent may not is in the first lines already.
                let why = match &standing.why {
                    Some(rights) => why.replace(rights.as_str(), "").trim_end().to_string(),
                    None => why,
                };
                doc.line(format!("{title}: could not be read. {why}"));
            }
        }
    }
    // The parts are in the words only: a second copy as data doubles the answer.
    let structured = json!({
        "level": standing.level.to_string(),
        "until": standing.until,
        "free_sudo": standing.free_sudo,
        "attention": attention,
    });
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

fn about_part(about: &Value, failed: &mut Vec<String>) -> Vec<String> {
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
    lines
}

/// The release serial of the update the spare root holds, when it can be
/// started, out of what `recab status` says.
fn waiting_update(status: &Value) -> Option<u64> {
    let fine = text(status, "other_holds") == "update"
        && status["other_bootable"].as_bool() != Some(false)
        && status["other_healthy"].as_bool() != Some(false);
    status["other_serial"].as_u64().filter(|_| fine)
}

fn roots_part(caller: &Caller, standing: &Standing, full: bool, attention: &mut Vec<String>, waiting: &mut Option<u64>) -> Found {
    if grant::roots().map_err(|why| format!("{why}."))? == Roots::One {
        return Ok(vec!["This computer has one root, so there is no spare one: `install`, `update` and `remove` with `for` `everyone` change the running system at once, with the level `change` and after the person says yes. `prepare_root` with `what` `update` installs the newest release into the running system, also with `change` and after the person says yes. `start_root` and `undo_settings` are for computers with two.".to_string()]);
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
    *waiting = waiting_update(&s);
    let plain = |key: &str| super::plain_word(text(&s, key), 20);
    let (booted, other, default, once) = (plain("booted"), plain("other"), plain("boot_default"), plain("next_boot_once"));
    let starts = if once.is_empty() { default.clone() } else { once.clone() };
    let startup = text(&s, "startup");
    let not_default = s["booted_is_default"].as_bool() == Some(false);
    let mut lines = vec![format!(
        "Running: root {booted}{}. Spare: root {other}.",
        if not_default { ", which is not the boot default" } else { "" }
    )];
    lines.push(if starts.is_empty() && s["other_bootable"].is_null() {
        "Which root is the boot default is not known without root.".to_string()
    } else if starts.is_empty() {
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
    let root_states = crate::root_states::read_root_states(&s);
    if let Some((_, other_state)) = root_states {
        use crate::root_states::OtherRoot;
        match other_state {
            OtherRoot::BeingWritten => spare.push("is being written right now".to_string()),
            OtherRoot::CopyCutOff => spare.push("cannot be started: a copy into it did not finish".to_string()),
            OtherRoot::ChangeCutOff => spare.push("cannot be started: a Recipe change into it was cut off".to_string()),
            OtherRoot::CannotStart => spare.push("cannot be started".to_string()),
            OtherRoot::ShouldNotStart => spare.push("should not be started: its checks found a problem".to_string()),
            OtherRoot::DidNotStart => spare.push("did not start well last time it was tried".to_string()),
            OtherRoot::NotComparable => spare.push("cannot be compared with the running root yet".to_string()),
            OtherRoot::BothChanged | OtherRoot::Ahead | OtherRoot::Behind | OtherRoot::SameNotChecked | OtherRoot::Same => {}
        }
    } else {
        if s["other_bootable"].as_bool() == Some(false) {
            spare.push("cannot be started: a copy into it did not finish".to_string());
        } else if s["other_healthy"].as_bool() == Some(false) {
            spare.push("should not be started: its checks found a problem".to_string());
        }
        if s["other_writing"]["since"].is_string() {
            spare.push("a Recipe write into it is not recorded as finished: it is still running, or it was interrupted".to_string());
        }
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
    if full {
        for problem in texts_of(&s, "other_problems") {
            lines.push(format!("Problem found in root {other}: {}", word(&problem, 200)));
        }
        if let Some(recorded) = s["other_recorded"].as_str() {
            lines.push(format!("What root {other} holds was recorded {}.", word(recorded, 40)));
        }
    }
    let failures = texts_of(&s, "new_failures").iter().map(|name| word(name, 60)).collect::<Vec<_>>().join(", ");
    if let Some((booted_state, other_state)) = root_states {
        use crate::root_states::{BootedRoot, OtherRoot};
        match booted_state {
            BootedRoot::HeldBack | BootedRoot::NotKept => {
                let back = if default.is_empty() || default == booted { other.clone() } else { default.clone() };
                attention.push(format!(
                    "Root {booted} is running and is not kept{}. The next start goes back to root {back}. `start_root` with `what` `keep` keeps it, after the person says yes.",
                    if failures.is_empty() { ": a service failed that worked on the other root".to_string() } else { format!(": {failures} failed, which worked on the other root") }
                ));
            }
            BootedRoot::Starting => attention.push(format!("Root {booted} is still starting. It becomes the boot default when it has finished without a new failure.")),
            BootedRoot::Restarting => attention.push(format!("Root {booted} did not finish starting, so the computer restarts into the boot default.")),
            BootedRoot::Unknown => attention.push(format!("It could not be told whether root {booted} finished starting.")),
            BootedRoot::Kept => {
                if not_default {
                    attention.push(format!(
                        "Root {booted} is running and is not the boot default.{}",
                        if starts.is_empty() { String::new() } else { format!(" The next start goes into root {starts}.") }
                    ));
                }
            }
        }
        match other_state {
            OtherRoot::BeingWritten => attention.push(format!("Root {other} is being written right now. Wait for the write to finish before copying into or starting it.")),
            OtherRoot::CopyCutOff | OtherRoot::CannotStart => attention.push(format!("Root {other} cannot be started: a copy into it did not finish. `prepare_root` with `what` `copy` makes it again.")),
            OtherRoot::ChangeCutOff => attention.push(format!("Root {other} cannot be started: a Recipe change into it was cut off. Recover it with `recipe --system recover`, or run `prepare_root` with `what` `copy` to make it again.")),
            OtherRoot::ShouldNotStart => attention.push(format!("Root {other} should not be started: its checks found a problem. `system` with `part` `roots` names it.")),
            OtherRoot::DidNotStart | OtherRoot::NotComparable | OtherRoot::BothChanged | OtherRoot::Ahead | OtherRoot::Behind | OtherRoot::SameNotChecked | OtherRoot::Same => {}
        }
    } else {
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
    Ok(lines)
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

/// The release there is to install, out of what `release.known` says: a newer
/// one, or the installed one while it is only partly installed.
pub(crate) fn newer_release(known: &Value) -> Option<&Value> {
    let check = &known["check"];
    crate::release::newer(check).or_else(|| {
        (Computer::of(check) == Computer::PartlyInstalled && check["available"].is_object())
            .then_some(&check["available"])
    })
}

fn release_part(caller: &Caller, full: bool, waiting: Option<u64>, attention: &mut Vec<String>) -> Found {
    // What recupdate knows without the network: nothing here asks it.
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
    let check = &known["check"];
    let one_root = grant::roots() == Ok(Roots::One);
    // This computer first: "up to date" needs both.
    let computer = Computer::of(check);
    if let Some(said) = crate::release::computer_for_agent(check, one_root) {
        lines.push(said.clone());
        attention.push(said);
    }
    let channel = Channel::of(check);
    let said = crate::release::channel_for_agent(check);
    if matches!(channel, Channel::Refused | Channel::Unknown) {
        attention.push(said.clone());
    }
    lines.push(if channel == Channel::NothingNewer && computer.whole() { format!("Up to date. {said}") } else { said });
    if let Some(available) = crate::release::newer(check) {
        let newest = word(text(available, "version"), 40);
        lines.push(format!("Newest known: {newest}{}.", if text(available, "date").is_empty() { String::new() } else { format!(", of {}", word(text(available, "date"), 20)) }));
        let staged = check["staged_in_other"]["serial"].as_u64();
        if (waiting.is_some() && available["serial"].as_u64() == waiting)
            || (staged.is_some() && staged >= available["serial"].as_u64())
        {
            lines.push("The spare root holds that release already.".to_string());
        } else if computer != Computer::Installing && !computer.cut_off() {
            attention.push(if one_root {
                format!("A newer release is known: {newest}. `prepare_root` with `what` `update` installs it into the running system, after the person says yes.")
            } else {
                format!("A newer release is known: {newest}. `prepare_root` with `what` `update` installs it into the spare root.")
            });
        }
        if full {
            let notes = text(available, "notes");
            if !notes.is_empty() {
                lines.push(format!("What is new: {}", word(notes, 400)));
            }
            if let Some(bytes) = available["download_bytes"].as_u64().filter(|bytes| *bytes > 0) {
                lines.push(format!("Download: {} for the system itself; changed programs are downloaded while installing.", bytes_words(bytes)));
            }
        }
    }
    if let Some(at) = check["checked_at"].as_str() {
        let age = match rfc3339(at) {
            Some(at) if at <= unix_secs() => format!("{} ago", elapsed(unix_secs() - at)),
            _ => format!("at {}", word(at, 40)),
        };
        lines.push(format!("The channel last answered {age}; this asked nobody. `recupdate check --json` asks it now."));
    }
    if check["automatic"].as_bool() == Some(false) {
        lines.push("Automatic checks are off.".to_string());
    }
    Ok(lines)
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

/// Whether a loader version is newer than another, in the order of recboot's
/// `compare_versions`: runs of digits compare as numbers and runs of letters as
/// text, a number comes after letters, `~` before anything, and every other
/// character only splits.
fn version_newer(new: &str, old: &str) -> bool {
    // What each run sorts by. The end of a version is after `~` and before the rest.
    let key = |text: &str| {
        let mut key: Vec<(u8, usize, String)> = Vec::new();
        let mut chars = text.chars().peekable();
        while let Some(first) = chars.next() {
            if first == '~' {
                key.push((0, 0, String::new()));
            } else if first.is_ascii_alphanumeric() {
                let digits = first.is_ascii_digit();
                let mut run = first.to_string();
                while let Some(next) = chars.next_if(|c| c.is_ascii_alphanumeric() && c.is_ascii_digit() == digits) {
                    run.push(next);
                }
                if digits {
                    let number = run.trim_start_matches('0');
                    key.push((3, number.len(), number.to_string()));
                } else {
                    key.push((2, 0, run));
                }
            }
        }
        key.push((1, 0, String::new()));
        key
    };
    key(new) > key(old)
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
    Ok(lines)
}

/// From how many restarts by itself a service needs attention.
const MANY_RESTARTS: u64 = 10;

fn services_part(caller: &Caller, full: bool, failed: &mut Vec<String>, attention: &mut Vec<String>) -> Found {
    let list = read(caller, "services.states", json!({ "enabled": full })).map_err(why)?;
    if list["available"].as_bool() == Some(false) {
        return Err(super::sentence(&text_of(&list, "why"), 300));
    }
    let services: Vec<&Value> = list["services"].as_array().into_iter().flatten().collect();
    let by = |active: &str| services.iter().filter(|service| text(service, "active") == active).count();
    failed.extend(services.iter().filter(|service| text(service, "active") == "failed").map(|service| text(service, "unit").to_string()));
    // OpenRC's: stopped by somebody, or failed at the start; nothing tells which.
    let down: Vec<String> = services.iter().filter(|service| text(service, "sub") == "stopped-or-failed").map(|service| word(text(service, "unit"), 80)).collect();
    if !down.is_empty() {
        attention.push(format!(
            "{}: {}{}. `logs` with `service` may say why.",
            if down.len() == 1 { "One service starts with the computer and does not run now".to_string() } else { format!("{} services start with the computer and do not run now", down.len()) },
            down[..down.len().min(12)].join(", "),
            if down.len() > 12 { " and more" } else { "" }
        ));
    }
    let mut lines = vec![format!(
        "{} services: {} running, {} failed, {} not running.",
        services.len(),
        services.iter().filter(|service| text(service, "active") == "active" && text(service, "sub") == "running").count(),
        by("failed"),
        by("inactive")
    )];
    let restarts = |service: &Value| service["restarts"].as_u64().unwrap_or(0);
    for service in services.iter().filter(|service| restarts(service) >= MANY_RESTARTS) {
        attention.push(format!(
            "{} was restarted {} times by itself. `logs` with `service` says why.",
            word(text(service, "unit"), 80),
            restarts(service)
        ));
    }
    if full {
        // The order of the list: failed first. None for what is finished or
        // not in use, which is only counted.
        let rank = |service: &Value| match (text(service, "active"), text(service, "sub")) {
            ("failed", _) => Some(0),
            ("activating" | "deactivating" | "reloading", _) => Some(1),
            (_, "running") => Some(2),
            ("inactive", _) if text(service, "enabled") == "enabled" => Some(3),
            _ => None,
        };
        let mut listed: Vec<&Value> = services.iter().copied().filter(|service| rank(service).is_some()).collect();
        listed.sort_by_key(|service| rank(service));
        for (shown, service) in listed.iter().enumerate() {
            if shown == 120 {
                lines.push(format!("{} more are not listed.", listed.len() - shown));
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
        if services.len() > listed.len() {
            lines.push(format!("{} others are finished or not in use, and are not listed.", services.len() - listed.len()));
        }
    }
    Ok(lines)
}

fn disks_part(caller: &Caller, full: bool, attention: &mut Vec<String>) -> Found {
    let disks = read(caller, "disks.read", json!({})).map_err(why)?;
    let mut lines = Vec::new();
    let mounts: Vec<&Value> = disks["mounts"].as_array().into_iter().flatten().filter(|mount| real_disk(text(mount, "type"))).collect();
    // Every one is looked at for being full; only the list is cut.
    let listed = if full { 60 } else { 8 };
    for (at, mount) in mounts.iter().enumerate() {
        let size = mount["size"].as_u64().unwrap_or(0);
        let (Some(used), Some(free)) = (mount["used"].as_u64(), mount["free"].as_u64()) else {
            if at < listed {
                lines.push(format!("{} ({}): {}, how full is not known", word(text(mount, "target"), 80), word(text(mount, "type"), 20), bytes_words(size)));
            }
            continue;
        };
        if at < listed {
            lines.push(format!(
                "{} ({}): {} of {} used, {} free",
                word(text(mount, "target"), 80),
                word(text(mount, "type"), 20),
                bytes_words(used),
                bytes_words(size),
                bytes_words(free)
            ));
        }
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
        // `df` worked when it said of any mount how much is used; then `why` is `lsblk`'s.
        let sized = disks["mounts"].as_array().into_iter().flatten().any(|mount| mount["used"].is_u64());
        let what = if sized { "The disks could not be listed" } else { "How full the disks are could not be read" };
        lines.push(format!("{what}: {}", super::sentence(why, 200)));
    }
    Ok(lines)
}

fn network_part(caller: &Caller, standing: &Standing, full: bool) -> Found {
    let network = read(caller, "network.read", json!({})).map_err(why)?;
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
    if crate::ops::firewalld::instead() {
        let network = super::firewalld::network(caller, standing).map_err(why)?;
        super::firewalld::told(&network, standing, &mut lines);
        return Ok(lines);
    }
    // `recfirewall state`, its own words; the connections are told either way.
    match super::firewall::state(caller, standing) {
        Ok(state) if state.get("error").is_none() => {
            lines.push(format!("Firewall: {}", word(text(&state, "message"), 600)));
            let open = state["open"].as_array().cloned().unwrap_or_default();
            if !open.is_empty() {
                let each: Vec<String> = open
                    .iter()
                    .take(if full { 60 } else { 8 })
                    .map(|one| format!("{} ({})", word(text(one, "port"), 20), word(text(one, "why"), 60)))
                    .collect();
                lines.push(format!("Open: {}. `firewall_state` has who may use each.", each.join(", ")));
            }
        }
        Ok(state) => {
            lines.push(format!("Firewall: {}", word(text(&state["error"], "message"), 300)));
        }
        Err(problem) => lines.push(format!("Firewall: could not be read: {}", why(problem))),
    }
    Ok(lines)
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
    let a = args(
        arguments,
        "logs",
        &[
            "view",
            "service",
            "time",
            "importance",
            "text",
            "kind",
            "before",
            "after",
            "than",
            "at",
            "seconds",
        ],
    )?;
    let has_filter = a.text("service")?.is_some()
        || a.text("time")?.is_some()
        || a.number("importance", 0, 7)?.is_some()
        || a.text("text")?.is_some()
        || a.text("before")?.is_some()
        || a.text("after")?.is_some()
        || a.text("kind")?.is_some();
    let view = match a.text("view")? {
        Some(v) => v,
        None if a.text("than")?.is_some() => "new",
        None if a.text("at")?.is_some() => "around",
        None if has_filter => "lines",
        None => "summary",
    };
    let service = a.text("service")?;
    let time = a.text("time")?;
    let importance = a.number("importance", 0, 7)?.map(|n| n as u16);
    let search_text = a.text("text")?;
    let kind = a.text("kind")?;
    let before = a.text("before")?;
    let after = a.text("after")?;
    let than = a.text("than")?;
    let at = a.text("at")?;
    let seconds = a.number("seconds", 1, 600)?;

    match view {
        "summary" => {
            if before.is_some() || after.is_some() || kind.is_some() || than.is_some() || at.is_some() || seconds.is_some() {
                return Err(bad("`view` `summary` takes only `service`, `time`, `importance` and `text`."));
            }
            logs_summary(service, time, importance, search_text)
        }
        "new" => {
            if before.is_some() || after.is_some() || kind.is_some() || time.is_some() || at.is_some() || seconds.is_some() {
                return Err(bad("`view` `new` takes `than`, `service`, `importance` and `text`."));
            }
            logs_new(than, service, importance, search_text)
        }
        "lines" => {
            if than.is_some() || seconds.is_some() {
                return Err(bad("`view` `lines` does not take `than` or `seconds`."));
            }
            if let Some(mark) = at {
                if service.is_some() || time.is_some() || importance.is_some() || search_text.is_some() || kind.is_some() || before.is_some() || after.is_some() {
                    return Err(bad("Pass `at` alone with `view` `lines` to inspect one log line."));
                }
                return logs_line_detail(mark);
            }
            if let Some(k) = kind {
                return logs_lines_kind(k, service, time, importance, search_text, before, after);
            }
            logs_lines_legacy(caller, service, time, importance, search_text, before, after)
        }
        "around" => {
            let target = at.ok_or_else(|| bad("`view` `around` needs `at` (a line mark or a time)."))?;
            if service.is_some() || time.is_some() || importance.is_some() || search_text.is_some() || kind.is_some() || before.is_some() || after.is_some() || than.is_some() {
                return Err(bad("`view` `around` takes only `at` and `seconds`."));
            }
            logs_around(target, seconds)
        }
        "kept" => {
            if has_filter || than.is_some() || at.is_some() || seconds.is_some() {
                return Err(bad("`view` `kept` takes no other arguments."));
            }
            logs_kept()
        }
        _ => Err(bad("`view` is `summary`, `new`, `lines`, `around` or `kept`.")),
    }
}

const LOG_ROOM: usize = 8_000;

fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out.chars().rev().collect()
}

fn logs_summary(
    service: Option<&str>,
    time: Option<&str>,
    importance: Option<u16>,
    search_text: Option<&str>,
) -> Out {
    let res = ops::journal::summary(service, time, importance, search_text)?;
    let mut doc = Doc::new();
    if !res.verified {
        doc.line("Sender names are unverified on this system (BusyBox syslogd).");
    }
    if res.incomplete {
        let from = res
            .counted_from
            .map(clock)
            .unwrap_or_else(|| "unknown".to_string());
        doc.line(format!(
            "Time limit reached (20s): counted newest lines back to {from} only."
        ));
    }
    if res.partial {
        doc.line("This account sees less than root sees: some lines may be missing.");
    }
    if res.kinds.is_empty() {
        doc.line(format!(
            "No log lines with importance {} or more urgent in {}. Widen `time` or raise `importance`.",
            res.importance, res.span_label
        ));
        return reply(
            doc,
            json!({
                "view": "summary",
                "lines": 0,
                "kinds": 0,
                "partial": res.partial,
                "incomplete": res.incomplete,
            }),
        );
    }
    let shown_cap = res.kinds.len().min(20);
    doc.line(format!(
        "In {}: {} lines (importance {} or more urgent), {} kind{}{}. Showing first {}:",
        res.span_label,
        fmt_count(res.total_lines),
        res.importance,
        fmt_count(res.kinds.len() as u64),
        if res.kinds.len() == 1 { "" } else { "s" },
        if res.other_kinds_overflow {
            format!(" (+{} lines in other kinds above 2,000)", fmt_count(res.other_lines))
        } else {
            String::new()
        },
        shown_cap
    ));
    let mut block = String::new();
    let mut shown = 0usize;
    for k in res.kinds.iter().take(shown_cap) {
        let status = if k.recent_count > 0 {
            let per_min = (k.recent_count / 10).max(1);
            format!("still going on, about {per_min} a minute")
        } else {
            "stopped by itself".to_string()
        };
        let entry = format!(
            "p{}  {}x  {}  \"{}\"\n    first {}, last {}  {}  id {}\n",
            k.priority,
            fmt_count(k.count),
            word(&k.sender, 48),
            word(&k.sample, 240),
            clock(k.first_at),
            clock(k.last_at),
            status,
            k.id
        );
        if block.len() + entry.len() > LOG_ROOM {
            break;
        }
        block.push_str(&entry);
        shown += 1;
    }
    doc.quoted("the logs of this system", &block, LOG_ROOM);
    if shown < res.kinds.len() {
        doc.line(format!(
            "{} more kind{} omitted. Narrow with `service`, `importance` or `text`, or inspect one with `logs(view=\"lines\", kind=\"ID\")`.",
            res.kinds.len() - shown,
            if res.kinds.len() - shown == 1 { "" } else { "s" }
        ));
    }
    let mut footer = Vec::new();
    if let (Some(used), Some(max)) = (res.usage_bytes, res.max_use_bytes) {
        if max > 0 && used.saturating_mul(100) / max >= 95 {
            footer.push(format!("Log: full at {}", bytes_words(max)));
        } else {
            footer.push(format!("Log: {} of {} used", bytes_words(used), bytes_words(max)));
        }
    } else if let Some(used) = res.usage_bytes {
        footer.push(format!("Log: {}", bytes_words(used)));
    }
    if let Some(oldest) = res.oldest_kept {
        footer.push(format!("oldest line {}", clock(oldest)));
    }
    if !footer.is_empty() {
        doc.line(format!("{}.", footer.join("; ")));
    }
    let kinds_json: Vec<Value> = res
        .kinds
        .iter()
        .take(shown)
        .map(|k| {
            json!({
                "id": k.id,
                "priority": k.priority,
                "count": k.count,
                "first_at": k.first_at,
                "last_at": k.last_at,
                "recent": k.recent_count > 0,
            })
        })
        .collect();
    reply(
        doc,
        json!({
            "view": "summary",
            "lines": res.total_lines,
            "kinds": res.kinds.len(),
            "shown": shown,
            "partial": res.partial,
            "incomplete": res.incomplete,
            "other_lines": res.other_lines,
            "entries": kinds_json,
        }),
    )
}

fn logs_new(
    than: Option<&str>,
    service: Option<&str>,
    importance: Option<u16>,
    search_text: Option<&str>,
) -> Out {
    let res = ops::journal::compare_new(than, service, importance, search_text)?;
    let mut doc = Doc::new();
    if !res.verified {
        doc.line("Sender names are unverified on this system (BusyBox syslogd).");
    }
    if !res.comparable {
        doc.line(res.reason.clone().unwrap_or_else(|| {
            "The log does not go back far enough to compare.".to_string()
        }));
        return reply(
            doc,
            json!({
                "view": "new",
                "comparable": false,
                "lines": 0,
                "partial": res.partial,
                "incomplete": res.incomplete,
                "oldest_kept": res.oldest_kept,
            }),
        );
    }
    if res.incomplete {
        doc.line("Time limit reached while scanning; comparison is incomplete.");
    }
    if res.partial {
        doc.line("This account sees less than root sees: some lines may be missing.");
    }
    if res.new_kinds.is_empty() && res.spiked_kinds.is_empty() && res.stopped_serious.is_empty() {
        doc.line(format!(
            "Nothing new, no 10x spikes, and no stopped serious errors compared with {}.",
            res.label
        ));
        return reply(
            doc,
            json!({
                "view": "new",
                "comparable": true,
                "lines": 0,
                "new_count": 0,
                "spiked_count": 0,
                "stopped_count": 0,
                "partial": res.partial,
                "incomplete": res.incomplete,
            }),
        );
    }
    let mut block = String::new();
    let mut push = |line: String| -> bool {
        if block.len() + line.len() > LOG_ROOM {
            false
        } else {
            block.push_str(&line);
            true
        }
    };
    if !res.new_kinds.is_empty() {
        push(format!("NEW ({}):\n", res.new_kinds.len()));
        for k in &res.new_kinds {
            if !push(format!(
                "  p{}  {}x  {}  \"{}\"  id {}\n",
                k.priority,
                fmt_count(k.count),
                word(&k.sender, 48),
                word(&k.sample, 200),
                k.id
            )) {
                break;
            }
        }
    }
    if !res.spiked_kinds.is_empty() {
        push(format!("10x MORE FREQUENT ({}):\n", res.spiked_kinds.len()));
        for item in &res.spiked_kinds {
            if !push(format!(
                "  p{}  {}x (was {}x, {:.0}x rate)  {}  \"{}\"  id {}\n",
                item.stat.priority,
                fmt_count(item.stat.count),
                fmt_count(item.before_count),
                item.rate_ratio,
                word(&item.stat.sender, 48),
                word(&item.stat.sample, 180),
                item.stat.id
            )) {
                break;
            }
        }
    }
    if !res.stopped_serious.is_empty() {
        push(format!("STOPPED SERIOUS (p0-p3, {}):\n", res.stopped_serious.len()));
        for k in &res.stopped_serious {
            if !push(format!(
                "  p{}  was {}x  {}  \"{}\"  id {}\n",
                k.priority,
                fmt_count(k.count),
                word(&k.sender, 48),
                word(&k.sample, 200),
                k.id
            )) {
                break;
            }
        }
    }
    doc.line(format!(
        "Compared with {} (importance {} or more urgent): {} new, {} spiked (>=10x), {} stopped serious.",
        res.label,
        res.importance,
        res.new_kinds.len(),
        res.spiked_kinds.len(),
        res.stopped_serious.len()
    ));
    doc.quoted("the logs of this system", &block, LOG_ROOM);
    reply(
        doc,
        json!({
            "view": "new",
            "comparable": true,
            "lines": res.new_kinds.len() + res.spiked_kinds.len() + res.stopped_serious.len(),
            "new_count": res.new_kinds.len(),
            "spiked_count": res.spiked_kinds.len(),
            "stopped_count": res.stopped_serious.len(),
            "partial": res.partial,
            "incomplete": res.incomplete,
        }),
    )
}

fn format_dedup_lines(lines: &[ops::journal::MatchedLine], target_mark: Option<&str>) -> (String, usize) {
    // Collapse consecutive identical (sender, priority, text) lines.
    struct Group<'a> {
        line: &'a ops::journal::MatchedLine,
        count: usize,
        is_target: bool,
    }
    let mut groups: Vec<Group<'_>> = Vec::new();
    for l in lines {
        let is_target = target_mark.is_some_and(|t| t == l.cursor);
        if let Some(last) = groups.last_mut() {
            if !is_target
                && !last.is_target
                && last.line.sender == l.sender
                && last.line.priority == l.priority
                && last.line.text == l.text
            {
                last.count += 1;
                continue;
            }
        }
        groups.push(Group {
            line: l,
            count: 1,
            is_target,
        });
    }
    let mut block = String::new();
    let mut shown_lines = 0usize;
    for g in groups.iter().rev() {
        let marker = if g.is_target { "* " } else { "" };
        let dup = if g.count > 1 {
            format!(" ({}x)", g.count)
        } else {
            String::new()
        };
        let one = format!(
            "{}{} {} p{} {} [{}]{}\n",
            marker,
            clock(g.line.at),
            word(&g.line.sender, 48),
            g.line.priority,
            word(&g.line.text, 320),
            word(&g.line.cursor, 64),
            dup
        );
        if block.len() + one.len() > LOG_ROOM {
            break;
        }
        block.insert_str(0, &one);
        shown_lines += g.count;
    }
    (block, shown_lines)
}

fn logs_lines_kind(
    kind: &str,
    service: Option<&str>,
    time: Option<&str>,
    importance: Option<u16>,
    search_text: Option<&str>,
    before: Option<&str>,
    after: Option<&str>,
) -> Out {
    let res = ops::journal::lines_by_kind(kind, service, time, importance, search_text, before, after)?;
    let mut doc = Doc::new();
    if !res.verified {
        doc.line("Sender names are unverified on this system (BusyBox syslogd).");
    }
    if res.incomplete {
        doc.line("Time limit reached (20s): only part of the log was scanned.");
    }
    if res.partial {
        doc.line("This account sees less than root sees: some lines may be missing.");
    }
    if res.lines.is_empty() {
        doc.line(format!("No log line matches kind `{}`.", word(kind, 16)));
        return reply(
            doc,
            json!({
                "view": "lines",
                "lines": 0,
                "shown": 0,
                "partial": res.partial,
                "incomplete": res.incomplete,
            }),
        );
    }
    let (block, shown) = format_dedup_lines(&res.lines, None);
    let oldest_mark = res.lines.first().map(|l| l.cursor.as_str());
    let newest_mark = res.lines.last().map(|l| l.cursor.as_str());
    doc.line(format!(
        "{} line{} of kind `{}` (oldest first{}; marks in brackets for `before`/`after`/`at`).",
        res.lines.len(),
        if res.lines.len() == 1 { "" } else { "s" },
        word(kind, 16),
        if shown < res.lines.len() { format!("; newest {shown} shown") } else { String::new() }
    ));
    doc.quoted("the logs of this system", &block, LOG_ROOM);
    reply(
        doc,
        json!({
            "view": "lines",
            "lines": res.lines.len(),
            "shown": shown,
            "partial": res.partial,
            "incomplete": res.incomplete,
            "before": oldest_mark,
            "after": newest_mark,
        }),
    )
}

fn logs_line_detail(mark: &str) -> Out {
    let d = ops::journal::line_detail(mark)?;
    let mut doc = Doc::new();
    doc.line(format!(
        "Log line at {} (p{}, kind `{}`).",
        clock(d.at),
        d.priority,
        d.kind_id
    ));
    if host::init() != host::Init::Openrc {
        doc.line("Verified by journald:");
        doc.line(format!(
            "- Sender: {}{}",
            word(&d.sender, 120),
            if d.verified { "" } else { " (from SYSLOG_IDENTIFIER, unverified)" }
        ));
        if let Some(u) = &d.unit {
            doc.line(format!("- Unit: {}", word(u, 120)));
        }
        if let Some(u) = &d.user_unit {
            doc.line(format!("- User unit: {}", word(u, 120)));
        }
        if let Some(c) = &d.comm {
            doc.line(format!("- Program: {}", word(c, 80)));
        }
        if let Some(e) = &d.exe {
            doc.line(format!("- Executable: {}", word(e, 200)));
        }
        if let Some(p) = &d.pid {
            doc.line(format!("- PID: {}", word(p, 20)));
        }
        if let Some(u) = &d.uid {
            let name = d.user.as_deref().map(|n| format!(" ({})", word(n, 64))).unwrap_or_default();
            doc.line(format!("- Account: uid {}{name}", word(u, 20)));
        }
        if let Some(g) = &d.gid {
            doc.line(format!("- Group: gid {}", word(g, 20)));
        }
        if let Some(m) = &d.message_id {
            doc.line(format!("- MESSAGE_ID: {}", word(m, 64)));
        }
        if let Some(b) = &d.boot_id {
            doc.line(format!("- Boot: {}", word(b, 64)));
        }
        doc.line(format!("- Mark: {}", word(&d.cursor, 128)));
    } else {
        doc.line("Sender is unverified on this system (BusyBox syslogd).");
    }
    if d.partial {
        doc.line("This account sees less than root sees: some lines may be missing.");
    }
    let mut quoted_body = format!("message: {}\n", word(&d.message, 4000));
    if let Some(cmd) = &d.cmdline {
        quoted_body.push_str(&format!("cmdline: {}\n", word(cmd, 2000)));
    }
    doc.quoted("one log line and its command line", &quoted_body, LOG_ROOM);
    reply(
        doc,
        json!({
            "view": "lines",
            "lines": 1,
            "shown": 1,
            "partial": d.partial,
            "at": d.at,
            "priority": d.priority,
            "kind_id": d.kind_id,
            "cursor": d.cursor,
        }),
    )
}

fn logs_around(target: &str, seconds: Option<u64>) -> Out {
    let res = ops::journal::around(target, seconds)?;
    let mut doc = Doc::new();
    if !res.verified {
        doc.line("Sender names are unverified on this system (BusyBox syslogd).");
    }
    if res.incomplete {
        doc.line("Time limit reached (20s): only part of the window was scanned.");
    }
    if res.partial {
        doc.line("This account sees less than root sees: some lines may be missing.");
    }
    if res.lines.is_empty() {
        doc.line(format!(
            "No log lines (importance 6 or more urgent) within {} seconds of {}.",
            res.seconds,
            clock(res.center_at)
        ));
        return reply(
            doc,
            json!({
                "view": "around",
                "lines": 0,
                "shown": 0,
                "partial": res.partial,
                "incomplete": res.incomplete,
            }),
        );
    }
    let (block, shown) = format_dedup_lines(&res.lines, res.target_mark.as_deref());
    doc.line(format!(
        "{} line{} within {}s before and after {} (all senders, importance 6 or more urgent{}).",
        res.lines.len(),
        if res.lines.len() == 1 { "" } else { "s" },
        res.seconds,
        clock(res.center_at),
        if shown < res.lines.len() { format!("; {shown} shown") } else { String::new() }
    ));
    doc.quoted("the logs of this system", &block, LOG_ROOM);
    reply(
        doc,
        json!({
            "view": "around",
            "lines": res.lines.len(),
            "shown": shown,
            "partial": res.partial,
            "incomplete": res.incomplete,
        }),
    )
}

fn logs_kept() -> Out {
    let res = ops::journal::kept()?;
    let mut doc = Doc::new();
    if res.incomplete {
        let from = res
            .counted_from
            .map(clock)
            .unwrap_or_else(|| "unknown".to_string());
        doc.line(format!(
            "Time limit reached (20s): per-day and sender counts cover lines back to {from} only."
        ));
    }
    if res.partial {
        doc.line("This account sees less than root sees: some lines may be missing.");
    }
    let oldest = res
        .oldest_kept
        .map(clock)
        .unwrap_or_else(|| "unknown".to_string());
    let newest = res
        .newest_kept
        .map(clock)
        .unwrap_or_else(|| "unknown".to_string());
    doc.line(format!("Oldest line: {oldest}. Newest line: {newest}."));
    match (res.usage_bytes, res.max_use_bytes) {
        (Some(used), Some(max)) => {
            doc.line(format!(
                "Size: {} of {} limit ({} start-up{} kept).",
                bytes_words(used),
                bytes_words(max),
                res.boots_kept,
                if res.boots_kept == 1 { "" } else { "s" }
            ));
        }
        (Some(used), None) => {
            doc.line(format!("Size: {}.", bytes_words(used)));
        }
        _ => {}
    }
    let cfg = &res.settings;
    if res.verified {
        let mut settings_parts = Vec::new();
        if let Some(v) = &cfg.system_max_use {
            settings_parts.push(format!("SystemMaxUse={v}"));
        }
        if let Some(v) = &cfg.system_keep_free {
            settings_parts.push(format!("SystemKeepFree={v}"));
        }
        if let Some(v) = &cfg.max_retention_sec {
            settings_parts.push(format!("MaxRetentionSec={v}"));
        }
        if let Some(v) = &cfg.rate_limit_interval_sec {
            settings_parts.push(format!("RateLimitIntervalSec={v}"));
        }
        if let Some(v) = &cfg.rate_limit_burst {
            settings_parts.push(format!("RateLimitBurst={v}"));
        }
        if !settings_parts.is_empty() {
            doc.line(format!("Settings: {}.", settings_parts.join(", ")));
        }
        if let (Some(burst_str), Some((avail, mult))) = (&cfg.rate_limit_burst, res.multiplier_info) {
            if let Ok(base) = burst_str.parse::<u64>() {
                doc.line(format!(
                    "With {} free disk space, journald multiplies RateLimitBurst by {mult} (effective limit: ~{} lines per interval).",
                    bytes_words(avail),
                    base.saturating_mul(mult)
                ));
            }
        }
        if let Some(file) = &cfg.recmcp_override {
            doc.line(format!("Override file: {file}."));
        }
        if !res.unit_limits.is_empty() {
            let list: Vec<String> = res
                .unit_limits
                .iter()
                .map(|(u, b)| format!("{u} ({b}/30s)"))
                .collect();
            doc.line(format!("Per-service limits: {}.", list.join(", ")));
        }
    } else {
        doc.line("Sender names are unverified on this system (BusyBox syslogd).");
    }
    if !res.days.is_empty() {
        doc.line("Lines by day:");
        for (day, count) in res.days.iter().take(14) {
            doc.line(format!("- {day}: {}", fmt_count(*count)));
        }
    }
    if !res.top_senders.is_empty() {
        if res.verified {
            doc.line("Top senders:");
            for (s, count) in &res.top_senders {
                doc.line(format!("- {}: {}", word(s, 64), fmt_count(*count)));
            }
            if res.other_senders_lines > 0 {
                doc.line(format!("- other senders: {}", fmt_count(res.other_senders_lines)));
            }
        } else {
            let mut body = String::new();
            for (s, count) in &res.top_senders {
                body.push_str(&format!("{}: {}\n", word(s, 64), fmt_count(*count)));
            }
            if res.other_senders_lines > 0 {
                body.push_str(&format!("other senders: {}\n", fmt_count(res.other_senders_lines)));
            }
            doc.quoted("unverified top senders from syslog", &body, 2000);
        }
    }
    reply(
        doc,
        json!({
            "view": "kept",
            "oldest_kept": res.oldest_kept,
            "newest_kept": res.newest_kept,
            "usage_bytes": res.usage_bytes,
            "max_use_bytes": res.max_use_bytes,
            "boots_kept": res.boots_kept,
            "partial": res.partial,
            "incomplete": res.incomplete,
        }),
    )
}

fn logs_lines_legacy(
    caller: &Caller,
    service: Option<&str>,
    time: Option<&str>,
    importance: Option<u16>,
    search_text: Option<&str>,
    before: Option<&str>,
    after: Option<&str>,
) -> Out {
    let mut asked = Map::new();
    for (key, val) in [
        ("unit", service),
        ("since", time),
        ("text", search_text),
        ("before", before),
        ("after", after),
    ] {
        if let Some(value) = val {
            asked.insert(key.to_string(), json!(value));
        }
    }
    if let Some(importance) = importance {
        asked.insert("priority".to_string(), json!(importance));
    }
    let answer = read(caller, "logs.read", Value::Object(asked))?;
    let mut doc = Doc::new();
    if answer["available"].as_bool() == Some(false) {
        doc.line(format!("The logs could not be read: {}", super::sentence(&text_of(&answer, "why"), 300)));
        return reply(doc, json!({"view": "lines", "lines": 0, "partial": false}));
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
        return reply(doc, json!({"view": "lines", "lines": 0, "partial": partial}));
    }
    let matched: Vec<ops::journal::MatchedLine> = lines
        .iter()
        .map(|l| ops::journal::MatchedLine {
            cursor: ops::journal::short_mark(l["cursor"].as_str().unwrap_or("")),
            at: l["at"].as_u64().unwrap_or(0),
            priority: l["priority"].as_u64().unwrap_or(6) as u8,
            sender: l["unit"].as_str().unwrap_or("-").to_string(),
            text: text(l, "text").to_string(),
        })
        .collect();
    let (block, shown) = format_dedup_lines(&matched, None);
    let oldest_mark = matched.first().map(|l| l.cursor.as_str());
    let newest_mark = matched.last().map(|l| l.cursor.as_str());
    doc.line(format!(
        "{} log line{}, oldest first{}.{}",
        lines.len(),
        if lines.len() == 1 { "" } else { "s" },
        if shown < lines.len() { format!("; the newest {shown} are shown") } else { String::new() },
        // With a note, `partial` is not about this account: the note says what.
        if partial && note.is_none() { " This account sees less than root sees: some lines may be missing." } else { "" }
    ));
    doc.quoted("the logs of this system", &block, LOG_ROOM);
    if shown < lines.len() || lines.len() >= 200 {
        doc.line("There may be older ones. Use `before`/`after` with a mark in brackets, or narrow with `service`, `importance` or `text`.");
    }
    reply(
        doc,
        json!({
            "view": "lines",
            "lines": lines.len(),
            "shown": shown,
            "partial": partial,
            "before": oldest_mark,
            "after": newest_mark,
        }),
    )
}

// ---------------------------------------------------------------- logs_change

pub(super) fn logs_change(arguments: &Value, caller: &Caller) -> Out {
    let a = args(
        arguments,
        "logs_change",
        &["action", "size", "days", "service", "lines", "why", "preview"],
    )?;
    let preview = a.flag("preview")?;
    let mut change = Map::new();
    for key in ["action", "size", "service", "why"] {
        if let Some(v) = arguments.get(key).filter(|v| !v.is_null()) {
            change.insert(key.to_string(), v.clone());
        }
    }
    for key in ["days", "lines"] {
        if let Some(v) = arguments.get(key).filter(|v| !v.is_null()) {
            change.insert(key.to_string(), v.clone());
        }
    }
    let change_val = Value::Object(change);
    let would = read(caller, "logs.preview", change_val.clone())?;
    if preview {
        let mut doc = Doc::new();
        doc.line(word(would["message"].as_str().unwrap_or_default(), 1000));
        if let Some(content) = would["content"].as_str() {
            doc.line(format!("File: {}", word(would["file"].as_str().unwrap_or(""), 200)));
            doc.quoted("planned drop-in file", content, 2000);
        }
        return reply(doc, would);
    }
    let op = op_named(caller, "logs.change")?;
    let checked = ops::check(op, &change_val, caller.side.by())?;
    helper::may(op, &checked.args())?;
    // Never asks the person (design section 10, decision 1).
    let plan = Plan {
        op,
        args: checked.args(),
        question: None,
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    };
    let done = go(caller, "logs_change", &plan, None)?;
    let answer = done.answer.ok_or_else(|| {
        super::failed("The change began a run instead of answering. This is a fault in this program.")
    })?;
    let mut doc = Doc::new();
    doc.line(word(answer["message"].as_str().unwrap_or("Done."), 1000));
    doc.line(super::confirmed_words(done.confirmed));
    let mut out = answer;
    out["confirmed_by"] = json!(super::confirmed_name(done.confirmed));
    reply(doc, out)
}
