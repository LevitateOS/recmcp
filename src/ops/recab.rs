//! The recab operations of PLAN.md 3.2: their rows, and the command each one
//! runs, in the order `gui/recab/src/client.cpp` gives the arguments. Behind the
//! feature `system`. `recab combine` is in no app's order: its `--take` answers
//! come here as two lists of ids, one for each root.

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
    Op {
        name: "recab.combine-plan",
        arguments: &[],
        who: Who::Root,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recab.combine",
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
        name: "recab.copy-when",
        // With `days`, so many days; without, right before the next change.
        arguments: &[Argument::new("days", Kind::Other(days)).optional()],
        who: Who::Root,
        answer: Answer::JsonOrText,
        changes: true,
        build,
    },
    Op {
        name: "recab.copy",
        arguments: &[
            Argument::new("discard", Kind::Flag).optional(),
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
        name: "recab.update",
        arguments: &[
            Argument::new("reinstall", Kind::Flag).optional(),
            Argument::new("discard", Kind::Flag).optional(),
            Argument::new("fresh", Kind::Flag).optional(),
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
/// The longest `days` recab takes.
pub(crate) const MOST_DAYS: u64 = 365;

/// What `recab combine --dry-run` names a clash: `package:NAME` or `file:/PATH`.
fn clash_id(id: &str) -> bool {
    match id.split_once(':') {
        Some(("package", name)) => qualified_name(name).is_some_and(|_| !name.contains(':')),
        Some(("file", path)) => {
            path.starts_with('/') && path.len() <= 1024 && readable(path, 1024)
        }
        _ => false,
    }
}

fn clash_ids(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let ids = value.as_array().map(Vec::as_slice).unwrap_or_default();
    if ids.len() > MOST_CLASHES {
        return Err(bad_request(format!(
            "`{}` takes as `{}` at most {MOST_CLASHES} ids. With more clashes than that, the person combines in a terminal: `{}` lists them, and `{}` takes one `--take A ID` or `--take B ID` for each.",
            op.name,
            argument.name,
            crate::host::as_admin("recab combine --dry-run"),
            crate::host::as_admin("recab combine")
        )));
    }
    if !value.is_array() || !ids.iter().all(|id| id.as_str().is_some_and(clash_id)) {
        return Err(bad_request(format!(
            "`{}` takes as `{}` a list of ids, each `package:NAME` or `file:/PATH`.",
            op.name, argument.name
        )));
    }
    Ok(value.clone())
}

fn days(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    match value.as_u64() {
        Some(days) if (1..=MOST_DAYS).contains(&days) => Ok(value.clone()),
        _ => Err(bad_request(format!(
            "`{}` takes as `{}` a whole number from 1 to {MOST_DAYS}.",
            op.name, argument.name
        ))),
    }
}

fn build(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    if call.flag("cancel") && (call.flag("unchecked") || call.flag("older")) {
        return Err(bad_request(
            "`recab.boot-other` takes `cancel` alone.",
        ));
    }
    let programs = &Programs::read(context);
    let prepared = match call.name() {
        // recab's status is its own form: schema 13 (gui/recab/src/status.cpp).
        "recab.status" => read(
            &programs.recab,
            words(&["status", "--json"]),
            Single::Json(Schema::Version(13)),
        ),
        "recab.changes" => comparison(&programs.recab, words(&["changes", "--json"])),
        "recab.combine-plan" => comparison(&programs.recab, words(&["combine", "--dry-run", "--json"])),
        "recab.combine" => {
            let mut arguments = vec!["combine".to_string()];
            let given = call.args();
            for (key, root) in [("take_a", "A"), ("take_b", "B")] {
                for id in given[key].as_array().into_iter().flatten().filter_map(Value::as_str) {
                    arguments.extend(words(&["--take", root, id]));
                }
            }
            arguments.push("--machine-events".to_string());
            arguments.push("--stop-on-stdin-close".to_string());
            run(
                call,
                programs,
                arguments,
                "Bringing the changes of both roots into the other root".to_string(),
                EventSink::Stderr,
                true,
            )
        }
        "recab.copy-when" => {
            let arguments = match call.args()["days"].as_u64() {
                Some(days) => words(&["copy-when", "days", &days.to_string(), "--json"]),
                None => words(&["copy-when", "before-change", "--json"]),
            };
            read(&programs.recab, arguments, Single::JsonOrText)
        }
        "recab.copy" => {
            let mut arguments = vec!["copy".to_string()];
            if call.flag("discard") {
                arguments.push("--discard-changes".to_string());
            }
            if call.flag("fresh") {
                arguments.push("--fresh".to_string());
            }
            arguments.push("--machine-events".to_string());
            arguments.push("--stop-on-stdin-close".to_string());
            run(
                call,
                programs,
                arguments,
                "Making the other root a copy of the booted root".to_string(),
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
            if call.flag("discard") {
                arguments.push("--discard-changes".to_string());
            }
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
            read(&programs.recab, arguments, Single::Json(Schema::Version(1)))
        }
        "recab.keep" => read(
            &programs.recab,
            words(&["keep", "--json"]),
            Single::Json(Schema::Version(1)),
        ),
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

fn words(arguments: &[&str]) -> Vec<String> {
    arguments.iter().map(|word| (*word).to_string()).collect()
}

fn read(program: &Path, arguments: Vec<String>, reading: Single) -> Prepared {
    let mut command = vec![program.display().to_string()];
    command.extend(arguments);
    Prepared::Read(Read::one(reading, command, READ_LIMIT))
}

/// A read of both roots in full, which a slow disk needs longer for.
fn comparison(program: &Path, arguments: Vec<String>) -> Prepared {
    let mut command = vec![program.display().to_string()];
    command.extend(arguments);
    Prepared::Read(Read::one(Single::Json(Schema::Version(1)), command, UPSTREAM_LIMIT))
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
