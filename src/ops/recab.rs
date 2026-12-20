//! The recab operations of PLAN.md 3.2: their rows, and the command each one
//! runs, in the order `gui/recab/src/client.cpp` gives the arguments. Behind the
//! feature `system`.

use super::system::Programs;
use crate::ops::{
    bad_request, Answer, Argument, Call, Context, Kind, Op, Prepared, Read, Schema, Single, Who,
    READ_LIMIT,
};
use crate::wire::{EventSink, Failure, RunTask};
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

fn build(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    if call.flag("cancel") && call.flag("unchecked") {
        return Err(bad_request(
            "`recab.boot-other` takes `cancel` or `unchecked`, not both.",
        ));
    }
    let programs = &Programs::read(context);
    let prepared = match call.name() {
        // recab's status is its own form: schema 12 (gui/recab/src/status.cpp).
        "recab.status" => read(
            &programs.recab,
            words(&["status", "--json"]),
            Single::Json(Schema::Version(12)),
        ),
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
            if call.flag("cancel") {
                arguments.push("--cancel".to_string());
            } else if call.flag("unchecked") {
                arguments.push("--unchecked".to_string());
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
