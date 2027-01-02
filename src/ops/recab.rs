//! The recab operations of recweb's docs/how-it-works.md, section 2.2: their
//! rows, and the command each one runs, in the order `gui/recab/src/client.cpp` gives the arguments. Behind the
//! feature `system`. The answers to a merge's clashes (`--take`) come here as two
//! lists of ids, one for each root.

use super::system::Programs;
use crate::ops::{
    bad_request, qualified_name, readable, Answer, Argument, Call, Context, Kind, Op, Prepared,
    Read, Schema, Single, Who, READ_LIMIT, UPSTREAM_LIMIT,
};
use crate::wire::{EventSink, Failure, RunTask};
use serde_json::Value;
use std::path::Path;

pub static OPS: &[Op] = &[
    Op {
        name: "recab.status",
        arguments: &[],
        who: Who::Best,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recab.changes",
        arguments: &[],
        who: Who::Root,
        answer: Answer::Json,
        changes: false,
        build,
    },
    // What an exact copy would erase.
    Op {
        name: "recab.copy-loss",
        arguments: &[],
        who: Who::Root,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recab.merge-plan",
        arguments: &[],
        who: Who::Root,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recab.compare",
        arguments: &[],
        who: Who::Root,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recab.copy",
        arguments: &[
            Argument::new("yes", Kind::Flag).optional(),
            Argument::new("fresh", Kind::Flag).optional(),
        ],
        who: Who::Root,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: true,
        },
        changes: true,
        build,
    },
    Op {
        name: "recab.merge",
        arguments: &[
            Argument::new("take_a", Kind::Other(clash_ids)).optional(),
            Argument::new("take_b", Kind::Other(clash_ids)).optional(),
        ],
        who: Who::Root,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: true,
        },
        changes: true,
        build,
    },
    Op {
        name: "recab.update",
        arguments: &[
            Argument::new("reinstall", Kind::Flag).optional(),
            Argument::new("fresh", Kind::Flag).optional(),
            Argument::new("take_a", Kind::Other(clash_ids)).optional(),
            Argument::new("take_b", Kind::Other(clash_ids)).optional(),
            Argument::new("allow_no_unlock", Kind::Flag).optional(),
        ],
        who: Who::Root,
        answer: Answer::Run {
            events: EventSink::Stdout,
            stoppable: true,
        },
        changes: true,
        build,
    },
    Op {
        name: "recab.boot-other",
        arguments: &[
            Argument::new("cancel", Kind::Flag).optional(),
            Argument::new("unchecked", Kind::Flag).optional(),
            Argument::new("older", Kind::Flag).optional(),
        ],
        who: Who::Root,
        answer: Answer::Json,
        changes: true,
        build,
    },
    Op {
        name: "recab.keep",
        arguments: &[],
        who: Who::Root,
        answer: Answer::Json,
        changes: true,
        build,
    },
    Op {
        name: "recab.settings-hidden",
        arguments: &[Argument::new("root", Kind::Other(hidden_root)).optional()],
        who: Who::Root,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recab.settings-reset",
        arguments: &[Argument::new("path", Kind::Path)],
        who: Who::Root,
        answer: Answer::JsonOrText,
        changes: true,
        build,
    },
    Op {
        name: "recab.settings-restore",
        arguments: &[Argument::new("name", Kind::Name)],
        who: Who::Root,
        answer: Answer::JsonOrText,
        changes: true,
        build,
    },
];

/// The most ids of one root's `--take`. No real pair of roots has so many
/// clashes. Only a browser session sends them: root's helper refuses both.
const MOST_CLASHES: usize = 1000;
/// What `recab merge --dry-run` names a clash: `package:NAME`, `file:/PATH`, or
/// `root` where recab cannot tell what the other root has of its own.
fn clash_id(id: &str) -> bool {
    id == "root" || match id.split_once(':') {
        Some(("package", name)) => qualified_name(name).is_some_and(|_| !name.contains(':')),
        Some(("file", path)) => {
            path.starts_with('/') && path.len() <= 1024 && readable(path, 1024)
        }
        _ => false,
    }
}

fn hidden_root(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    match value.as_str() {
        Some("booted" | "other") => Ok(value.clone()),
        _ => Err(bad_request(format!(
            "`{}` takes as `{}` either `booted` or `other`.",
            op.name, argument.name
        ))),
    }
}

fn clash_ids(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let ids = value.as_array().map(Vec::as_slice).unwrap_or_default();
    if ids.len() > MOST_CLASHES {
        return Err(bad_request(format!(
            "`{}` takes as `{}` at most {MOST_CLASHES} ids. With more clashes than that, the person merges in a terminal: `{}` lists them, and `{}` takes one `--take A ID` or `--take B ID` for each.",
            op.name,
            argument.name,
            crate::host::as_admin("recab merge --dry-run"),
            crate::host::as_admin("recab merge")
        )));
    }
    if !value.is_array() || !ids.iter().all(|id| id.as_str().is_some_and(clash_id)) {
        return Err(bad_request(format!(
            "`{}` takes as `{}` a list of ids, each `package:NAME`, `file:/PATH` or `root`.",
            op.name, argument.name
        )));
    }
    Ok(value.clone())
}

fn build(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    if call.flag("cancel") && (call.flag("unchecked") || call.flag("older")) {
        return Err(bad_request(
            "`recab.boot-other` takes `cancel` alone.",
        ));
    }
    let taken = ["take_a", "take_b"].iter().any(|key| call.args()[*key].as_array().is_some_and(|ids| !ids.is_empty()));
    if call.flag("fresh") && taken {
        return Err(bad_request(format!(
            "`{}` takes `fresh` or `take_a` and `take_b`, not both.",
            call.name()
        )));
    }
    let programs = &Programs::read(context);
    let prepared = match call.name() {
        // recab's status is its own form: schema 13 (gui/recab/src/status.cpp).
        "recab.status" => read(
            &programs.recab,
            words(&["status", "--json"]),
            Single::Json(Schema::Version(13)),
        ),
        "recab.changes" => comparison(&programs.recab, words(&["changes", "--json"]), 1),
        "recab.copy-loss" => comparison(&programs.recab, words(&["copy", "--dry-run", "--json"]), 1),
        "recab.merge-plan" => comparison(&programs.recab, words(&["merge", "--dry-run", "--json"]), 1),
        // Both roots side by side, with the settings that hide a file of the
        // release (`hidden_settings`).
        "recab.compare" => comparison(&programs.recab, words(&["compare", "--json"]), 2),
        "recab.copy" | "recab.merge" => {
            let merge = call.name() == "recab.merge";
            let mut arguments = vec![if merge { "merge" } else { "copy" }.to_string()];
            if merge {
                arguments.extend(takes(call));
            }
            for (key, option) in [("yes", "--yes"), ("fresh", "--fresh")] {
                if !merge && call.flag(key) {
                    arguments.push(option.to_string());
                }
            }
            arguments.push("--machine-events".to_string());
            arguments.push("--stop-on-stdin-close".to_string());
            run(
                call,
                programs,
                arguments,
                if merge {
                    "Merging the booted root into the other root"
                } else {
                    "Copying the booted root to the other root"
                }
                .to_string(),
                EventSink::Stderr,
                true,
            )
        }
        // `recab update` writes its steps and its result on standard output,
        // as JSON, so its events come from there.
        "recab.update" => {
            let reinstall = call.flag("reinstall");
            let mut arguments = vec!["update".to_string()];
            if reinstall {
                arguments.push("--reinstall".to_string());
            }
            arguments.extend(takes(call));
            if call.flag("fresh") {
                arguments.push("--fresh".to_string());
            }
            if call.flag("allow_no_unlock") {
                arguments.push("--allow-initramfs-without-unlock".to_string());
            }
            arguments.push("--stop-on-stdin-close".to_string());
            arguments.push("--json".to_string());
            let title = if reinstall {
                "Installing the release again into the other root"
            } else {
                "Installing the newest release into the other root"
            };
            run(
                call,
                programs,
                arguments,
                title.to_string(),
                EventSink::Stdout,
                true,
            )
        }
        "recab.boot-other" => {
            let mut arguments = vec!["boot-other".to_string()];
            for (key, option) in [
                ("cancel", "--cancel"),
                ("unchecked", "--unchecked"),
                ("older", "--older"),
            ] {
                if call.flag(key) {
                    arguments.push(option.to_string());
                }
            }
            arguments.push("--json".to_string());
            // recab compares both roots before it picks the other one.
            comparison(&programs.recab, arguments, 1)
        }
        "recab.keep" => read(
            &programs.recab,
            words(&["keep", "--json"]),
            Single::Json(Schema::Version(1)),
        ),
        "recab.settings-hidden" => {
            let mut arguments = words(&["settings", "hidden"]);
            if let Some(root) = call.text("root") {
                arguments.push("--root".to_string());
                arguments.push(root.to_string());
            }
            arguments.push("--json".to_string());
            read(&programs.recab, arguments, Single::Json(Schema::Version(1)))
        }
        "recab.settings-reset" => {
            let path = call.text("path").unwrap_or_default();
            read(
                &programs.recab,
                words(&["settings", "reset", path]),
                Single::JsonOrText,
            )
        }
        "recab.settings-restore" => {
            let name = call.text("name").unwrap_or_default();
            read(
                &programs.recab,
                words(&["settings", "restore", name, "--yes"]),
                Single::JsonOrText,
            )
        }
        other => return Err(bad_request(format!("`{other}` has no recab command."))),
    };
    Ok(prepared)
}

/// `--take A ID` and `--take B ID`, from the two lists.
fn takes(call: &Call) -> Vec<String> {
    let given = call.args();
    let mut arguments = Vec::new();
    for (key, root) in [("take_a", "A"), ("take_b", "B")] {
        for id in given[key].as_array().into_iter().flatten().filter_map(Value::as_str) {
            arguments.extend(words(&["--take", root, id]));
        }
    }
    arguments
}

fn words(arguments: &[&str]) -> Vec<String> {
    arguments.iter().map(|word| (*word).to_string()).collect()
}

fn read(program: &Path, arguments: Vec<String>, reading: Single) -> Prepared {
    let mut command = vec![program.display().to_string()];
    command.extend(arguments);
    Prepared::Read(Read::one(reading, command, READ_LIMIT))
}

/// A read of both roots in full, which a slow disk needs longer for.
fn comparison(program: &Path, arguments: Vec<String>, schema: u64) -> Prepared {
    let mut command = vec![program.display().to_string()];
    command.extend(arguments);
    Prepared::Read(Read::one(Single::Json(Schema::Version(schema)), command, UPSTREAM_LIMIT))
}

fn run(
    call: &Call,
    programs: &Programs,
    arguments: Vec<String>,
    title: String,
    events: EventSink,
    stoppable: bool,
) -> Prepared {
    let mut command = vec![programs.recab.display().to_string()];
    command.extend(arguments);
    Prepared::Run(RunTask {
        op: call.name().to_string(),
        args: call.args(),
        title,
        command,
        events,
        stoppable,
        by: call.by(),
        shell: None,
        confirmed_by: None,
    })
}
