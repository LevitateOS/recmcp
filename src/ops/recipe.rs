//! The Recipe operations: the command each one runs, in the order the desktop
//! app gives the arguments.
//!
//! A program takes [`OPS`] and one of the two sets that change the sources:
//! [`OWN_SOURCES`] where the catalog is the account's own store,
//! [`SYSTEM_SOURCES`] where it is the system's and only root may change it.
//! Which store that is says [`crate::Surface::store`].

use super::{
    bad_request, failed, tool, Answer, Argument, Call, Context, Keep, Kind, Op, Place, Prepared,
    Read, Schema, Single, Who, READ_LIMIT, UPSTREAM_LIMIT,
};
use crate::wire::{By, EventSink, Failure, RunTask};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Recipe's JSON carries `schema_version` 1 (`catalog::SCHEMA_VERSION`), in
/// `list`, `installed`, `updates` (both places), `state`, `storage` and `history`
/// (both places).
const JSON_SCHEMA: Schema = Schema::Version(1);

/// Where Recipe keeps the system's recipes, sources and records.
const SYSTEM_STORE: &str = "/var/lib/recipe";

/// Where a system change keeps its downloads, build material and logs
/// (`producer_dirs` in Recipe's system route).
const SYSTEM_STATE: &str = "/var/lib/recipe/system-producer/state";

const PLACE: Argument = Argument::new("place", Kind::Place);
const NAME: Argument = Argument::new("name", Kind::Name);
const NAMES: Argument = Argument::new("names", Kind::Names);
const KEEP: Argument = Argument::new("keep", Kind::Bool).optional();
/// The person's answer when Recipe paused because the other root holds the
/// previous system (`other_root_behind`): go on without `recab copy`. Only a
/// person in their own browser gives it ([`check_together`]).
const WITHOUT_COPY: Argument = Argument::new("without_copy", Kind::Flag).optional();

/// Reading the catalog and what is installed, and changing software.
pub static OPS: &[Op] = &[
    Op {
        name: "recipe.list",
        arguments: &[PLACE.optional()],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recipe.installed",
        arguments: &[PLACE],
        who: Who::MeOrBest,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recipe.updates",
        arguments: &[PLACE],
        who: Who::MeOrBest,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recipe.upstream",
        arguments: &[NAMES.optional()],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recipe.state",
        arguments: &[NAME],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recipe.storage",
        arguments: &[],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recipe.history",
        arguments: &[PLACE],
        who: Who::MeOrBest,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recipe.read",
        arguments: &[NAME, PLACE.optional()],
        who: Who::Person,
        answer: Answer::Text,
        changes: false,
        build,
    },
    Op {
        name: "recipe.info",
        arguments: &[NAME, PLACE.optional()],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "recipe.install-many",
        arguments: &[NAMES, KEEP],
        who: Who::Person,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: true,
        },
        changes: true,
        build,
    },
    Op {
        name: "recipe.remove-many",
        arguments: &[NAMES, Argument::new("only_program", Kind::Flag).optional()],
        who: Who::Person,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: true,
        },
        changes: true,
        build,
    },
    Op {
        name: "recipe.install",
        arguments: &[PLACE, NAME, KEEP, WITHOUT_COPY],
        who: Who::MeOrRoot,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: true,
        },
        changes: true,
        build,
    },
    // Finishes or undoes a system change that was cut off. Never `--abandon`:
    // that keeps the root as it is and stays with the person. Recipe's
    // `--stop-on-stdin-close` is for install, update and remove only.
    Op {
        name: "recipe.recover",
        arguments: &[],
        who: Who::Root,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: false,
        },
        changes: true,
        build,
    },
    Op {
        name: "recipe.download",
        arguments: &[NAME],
        who: Who::Person,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: true,
        },
        changes: true,
        build,
    },
    Op {
        name: "recipe.build",
        arguments: &[NAME, KEEP],
        who: Who::Person,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: true,
        },
        changes: true,
        build,
    },
    Op {
        name: "recipe.update",
        arguments: &[PLACE, NAMES, KEEP, WITHOUT_COPY],
        who: Who::MeOrRoot,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: true,
        },
        changes: true,
        build,
    },
    Op {
        name: "recipe.remove",
        arguments: &[
            PLACE,
            NAME,
            Argument::new("only_program", Kind::Flag).optional(),
            WITHOUT_COPY,
        ],
        who: Who::MeOrRoot,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: true,
        },
        changes: true,
        build,
    },
    Op {
        name: "recipe.cleanup",
        arguments: &[
            PLACE.optional(),
            NAME.optional(),
            Argument::new("what", Kind::Cleanup).optional(),
        ],
        who: Who::MeOrRoot,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: true,
        },
        changes: true,
        build,
    },
    Op {
        name: "recipe.cleanup-logs",
        arguments: &[PLACE.optional()],
        who: Who::MeOrRoot,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: false,
        },
        changes: true,
        build,
    },
    Op {
        name: "recipe.remove-image",
        arguments: &[],
        who: Who::Person,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: false,
        },
        changes: true,
        build,
    },
    Op {
        name: "recipe.refresh",
        arguments: &[PLACE.optional(), Argument::new("source", Kind::Source).optional()],
        who: Who::MeOrRoot,
        answer: Answer::Run {
            events: EventSink::Stderr,
            stoppable: false,
        },
        changes: true,
        build,
    },
];

/// The branch a source's list is on, as Recipe's `--branch`.
fn check_branch(_: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let plain = |text: &str| {
        (1..=128).contains(&text.len())
            && !text.starts_with('-')
            && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._/-".contains(&byte))
    };
    match value.as_str() {
        Some(text) if plain(text) => Ok(Value::String(text.to_string())),
        _ => Err(bad_request(format!("`{}` is not a branch.", argument.name))),
    }
}

const ADD_ARGUMENTS: &[Argument] = &[
    Argument::new("address", Kind::Address).optional(),
    Argument::new("branch", Kind::Other(check_branch)).optional(),
    Argument::new("folder", Kind::Folder).optional(),
];
const REMOVE_ARGUMENTS: &[Argument] = &[Argument::new("name", Kind::Source)];
/// The same for the account's own store, which can be asked for `everyone` too.
const OWN_ADD_ARGUMENTS: &[Argument] = &[
    PLACE.optional(),
    Argument::new("address", Kind::Address).optional(),
    Argument::new("branch", Kind::Other(check_branch)).optional(),
    Argument::new("folder", Kind::Folder).optional(),
];
const OWN_REMOVE_ARGUMENTS: &[Argument] =
    &[PLACE.optional(), Argument::new("name", Kind::Source)];
const SOURCES_ANSWER: Answer = Answer::Run {
    events: EventSink::Stderr,
    stoppable: false,
};

const fn sources(
    who: Who,
    add: &'static [Argument],
    remove: &'static [Argument],
) -> [Op; 2] {
    [
        Op {
            name: "recipe.source-add",
            arguments: add,
            who,
            answer: SOURCES_ANSWER,
            changes: true,
            build,
        },
        Op {
            name: "recipe.source-remove",
            arguments: remove,
            who,
            answer: SOURCES_ANSWER,
            changes: true,
            build,
        },
    ]
}

/// Changing the sources of the account's own store, and with `place`
/// `everyone` those of the system's, which only root's helper changes.
pub static OWN_SOURCES: &[Op] = &sources(Who::MeOrRoot, OWN_ADD_ARGUMENTS, OWN_REMOVE_ARGUMENTS);

/// Changing the sources of the system's store, for a program where only root
/// may ([`crate::Surface::store`] names it).
pub static SYSTEM_SOURCES: &[Op] = &sources(Who::Root, ADD_ARGUMENTS, REMOVE_ARGUMENTS);

/// The program and the store the commands name.
struct Programs {
    recipe: PathBuf,
    /// The `--package-root` of the commands that read or change the sources:
    /// where the computer's recipes and receipts are, as
    /// `RecipeClient::store()` names it. None leaves it to Recipe, which takes
    /// the account's own.
    store: Option<PathBuf>,
}

impl Programs {
    fn read(context: &Context) -> Programs {
        Programs {
            recipe: context
                .named("RECIPE")
                .unwrap_or_else(|| PathBuf::from(tool("recipe"))),
            store: context
                .named("RECIPE_STORE")
                .or_else(|| context.store.map(PathBuf::from)),
        }
    }
}

/// The `recipe` program this context runs.
pub fn program(context: &Context) -> PathBuf {
    Programs::read(context).recipe
}

/// The store whose sources are read, where one is named.
pub fn store(context: &Context) -> Option<PathBuf> {
    Programs::read(context).store
}

/// The arguments that only make sense together.
fn check_together(call: &Call) -> Result<(), Failure> {
    // `keep` is about the person's own material; Recipe refuses it with
    // `--system`, and the page asks before a change, so it is caught here.
    if call.place() == Place::Everyone && call.keep() != Keep::AsIs {
        return Err(bad_request(format!(
            "`{}` takes `keep` only for your own software (`place` `me`); Recipe refuses it for everyone.",
            call.name()
        )));
    }
    // Whether the other root loses what the running one got since is the
    // person's choice. root's helper for agents has no such argument either.
    if call.flag("without_copy") {
        if call.by() != By::Browser {
            return Err(bad_request(
                "`without_copy` is the person's own choice, made in the web console or in a terminal; it is not taken from an agent or its page.",
            ));
        }
        if call.place() != Place::Everyone {
            return Err(bad_request(format!(
                "`{}` takes `without_copy` only for everyone; your own software is in neither root.",
                call.name()
            )));
        }
    }
    // The recipe's own cleanup would run as root for everyone.
    if call.place() == Place::Everyone
        && call.name() == "recipe.cleanup"
        && call.text("name").is_some()
    {
        return Err(bad_request(
            "`recipe.cleanup` for everyone takes no `name`: the recipe's own cleanup would run as root. Clean up without a name, which cleans all of it.",
        ));
    }
    match call.name() {
        "recipe.source-add" if call.text("address").is_some() == call.text("folder").is_some() => {
            Err(bad_request(
                "`recipe.source-add` takes `address` or `folder`, one of the two.",
            ))
        }
        "recipe.source-add" if call.text("folder").is_some() && call.text("branch").is_some() => {
            Err(bad_request("`branch` goes with `address`; a folder has none."))
        }
        "recipe.update" | "recipe.install-many" | "recipe.remove-many"
            if call.texts("names").is_empty() =>
        {
            Err(bad_request(format!(
                "`{}` needs at least one name.",
                call.name()
            )))
        }
        _ => Ok(()),
    }
}

fn build(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    check_together(call)?;
    let programs = &Programs::read(context);
    let seen = seen(context);
    let everyone = call.place().everyone();
    let keep = keep_words(call.keep());
    let without_copy = call.flag("without_copy").then(|| "--without-copy".to_string());
    let name = call.text("name").unwrap_or_default();
    let prepared = match call.name() {
        "recipe.list" => read(
            &programs.recipe,
            with_catalog(words(&["list", "--json"]), programs, everyone),
            Single::Json(JSON_SCHEMA),
            READ_LIMIT,
        ),
        "recipe.installed" => read(
            &programs.recipe,
            system(everyone, &["installed", "--json"]),
            Single::Json(JSON_SCHEMA),
            READ_LIMIT,
        ),
        "recipe.updates" => read(
            &programs.recipe,
            system(everyone, &["updates", "--json"]),
            Single::Json(JSON_SCHEMA),
            READ_LIMIT,
        ),
        "recipe.upstream" => {
            let mut arguments = vec![
                "updates".to_string(),
                "--upstream".to_string(),
                "--json".to_string(),
            ];
            arguments.extend(call.texts("names").iter().map(|name| name.to_string()));
            read(
                &programs.recipe,
                arguments,
                Single::Json(JSON_SCHEMA),
                UPSTREAM_LIMIT,
            )
        }
        "recipe.state" => read(
            &programs.recipe,
            words(&["state", name, "--json"]),
            Single::Json(JSON_SCHEMA),
            READ_LIMIT,
        ),
        "recipe.storage" => read(
            &programs.recipe,
            words(&["storage", "--json"]),
            Single::Json(JSON_SCHEMA),
            READ_LIMIT,
        ),
        "recipe.history" => read(
            &programs.recipe,
            system(everyone, &["history", "--json"]),
            Single::Json(JSON_SCHEMA),
            READ_LIMIT,
        ),
        // `recipe info` says which file the recipe is; the answer is that file.
        "recipe.read" => read(
            &programs.recipe,
            with_catalog(words(&["info", name]), programs, everyone),
            Single::RecipeText,
            READ_LIMIT,
        ),
        "recipe.info" => read(
            &programs.recipe,
            with_catalog(words(&["info", name, "--json"]), programs, everyone),
            Single::Json(JSON_SCHEMA),
            READ_LIMIT,
        ),
        // One Recipe command for all the names: it installs each on its own and
        // says how each ended.
        "recipe.install-many" => {
            let names = call.texts("names");
            let mut arguments = vec!["install".to_string()];
            arguments.extend(names.iter().map(|name| name.to_string()));
            arguments.push("--machine-events".to_string());
            // The result on standard output: `outcomes`, one entry per name.
            arguments.push("--json".to_string());
            arguments.extend(keep);
            arguments.extend(seen);
            arguments.push("--stop-on-stdin-close".to_string());
            run(
                call,
                programs,
                arguments,
                format!("Installing {}", names.join(", ")),
                EventSink::Stderr,
                true,
            )
        }
        // One Recipe command here too, with one outcome per name.
        "recipe.remove-many" => {
            let names = call.texts("names");
            let mut arguments = vec!["remove".to_string()];
            arguments.extend(names.iter().map(|name| name.to_string()));
            arguments.push("--machine-events".to_string());
            arguments.push("--json".to_string());
            if call.flag("only_program") {
                arguments.push("--keep".to_string());
            }
            arguments.push("--stop-on-stdin-close".to_string());
            run(
                call,
                programs,
                arguments,
                format!("Removing {}", names.join(", ")),
                EventSink::Stderr,
                true,
            )
        }
        "recipe.install" => {
            let mut arguments = system(everyone, &["install", name, "--machine-events"]);
            arguments.extend(keep);
            arguments.extend(seen);
            arguments.extend(without_copy);
            arguments.push("--stop-on-stdin-close".to_string());
            run(
                call,
                programs,
                arguments,
                format!("Installing {name}"),
                EventSink::Stderr,
                true,
            )
        }
        "recipe.recover" => run(
            call,
            programs,
            words(&["--system", "recover", "--machine-events"]),
            "Finishing or undoing the system change that was cut off".to_string(),
            EventSink::Stderr,
            false,
        ),
        "recipe.download" => {
            let mut arguments = words(&["download", name, "--machine-events"]);
            arguments.extend(seen);
            arguments.push("--stop-on-stdin-close".to_string());
            run(
                call,
                programs,
                arguments,
                format!("Downloading {name}"),
                EventSink::Stderr,
                true,
            )
        }
        "recipe.build" => {
            let mut arguments = words(&["build", name, "--machine-events"]);
            arguments.extend(keep);
            arguments.extend(seen);
            arguments.push("--stop-on-stdin-close".to_string());
            run(
                call,
                programs,
                arguments,
                format!("Building {name}"),
                EventSink::Stderr,
                true,
            )
        }
        "recipe.update" => {
            let names = call.texts("names");
            let list = names.join(", ");
            let mut arguments = system(everyone, &["update"]);
            arguments.extend(names.iter().map(|name| name.to_string()));
            arguments.push("--machine-events".to_string());
            if !everyone {
                arguments.push("--json".to_string());
            }
            arguments.extend(keep);
            arguments.extend(seen);
            arguments.extend(without_copy);
            arguments.push("--stop-on-stdin-close".to_string());
            run(
                call,
                programs,
                arguments,
                format!("Updating {list}"),
                EventSink::Stderr,
                true,
            )
        }
        "recipe.remove" => {
            let mut arguments = system(everyone, &["remove", name, "--machine-events"]);
            if call.flag("only_program") {
                arguments.push("--keep".to_string());
            }
            arguments.extend(without_copy);
            arguments.push("--stop-on-stdin-close".to_string());
            run(
                call,
                programs,
                arguments,
                format!("Removing {name}"),
                EventSink::Stderr,
                true,
            )
        }
        "recipe.cleanup" => {
            let part = match call.text("what") {
                Some("downloads") => "downloads",
                Some("build") => "build material",
                _ => "downloads and build material",
            };
            let mut arguments = vec!["cleanup".to_string()];
            let title = if name.is_empty() {
                arguments.push("--machine-events".to_string());
                format!("Deleting the {part} of everything that is not installed")
            } else {
                arguments.push(name.to_string());
                arguments.push("--machine-events".to_string());
                format!("Deleting the {part} of {name}")
            };
            match call.text("what") {
                Some("downloads") => arguments.push("--downloads".to_string()),
                Some("build") => arguments.push("--build".to_string()),
                _ => {}
            }
            arguments.extend(seen);
            let title = if everyone {
                arguments.extend(words(&["--state-dir", SYSTEM_STATE]));
                format!("{title}, for everyone")
            } else {
                title
            };
            arguments.push("--stop-on-stdin-close".to_string());
            run(call, programs, arguments, title, EventSink::Stderr, true)
        }
        "recipe.cleanup-logs" => {
            let mut arguments = words(&["cleanup", "--logs"]);
            let title = if everyone {
                arguments.extend(words(&["--state-dir", SYSTEM_STATE]));
                "Deleting the logs, for everyone"
            } else {
                "Deleting the logs"
            };
            run(call, programs, arguments, title.to_string(), EventSink::Stderr, false)
        }
        "recipe.remove-image" => run(
            call,
            programs,
            words(&["runtime", "remove"]),
            "Deleting the build image".to_string(),
            EventSink::Stderr,
            false,
        ),
        "recipe.refresh" => {
            let source = call.text("source");
            let mut arguments = vec!["refresh".to_string()];
            arguments.extend(source.map(str::to_string));
            let arguments = with_catalog(arguments, programs, everyone);
            let title = match source {
                Some(source) => format!("Fetching the list of {source}"),
                None => "Fetching every source's list".to_string(),
            };
            run(call, programs, arguments, title, EventSink::Stderr, false)
        }
        "recipe.source-add" => {
            let mut arguments = vec!["source".to_string(), "add".to_string()];
            match (call.text("address"), call.text("folder")) {
                (Some(address), None) => {
                    arguments.push(address.to_string());
                    if let Some(branch) = call.text("branch") {
                        arguments.push("--branch".to_string());
                        arguments.push(branch.to_string());
                    }
                }
                (None, Some(folder)) => {
                    arguments.push("--path".to_string());
                    arguments.push(folder.to_string());
                }
                _ => return Err(bad_request("`recipe.source-add` names no source.")),
            }
            let arguments = with_catalog(arguments, programs, everyone);
            run(
                call,
                programs,
                arguments,
                "Adding the source".to_string(),
                EventSink::Stderr,
                false,
            )
        }
        "recipe.source-remove" => {
            let source = call.text("name").unwrap_or_default();
            run(
                call,
                programs,
                with_catalog(words(&["source", "remove", source]), programs, everyone),
                format!("Removing the source {source}"),
                EventSink::Stderr,
                false,
            )
        }
        other => return Err(bad_request(format!("`{other}` has no Recipe command."))),
    };
    Ok(prepared)
}

/// The command with `--package-root` at its end, where the store is named.
fn with_store(mut arguments: Vec<String>, programs: &Programs) -> Vec<String> {
    if let Some(store) = &programs.store {
        arguments.push("--package-root".to_string());
        arguments.push(store.display().to_string());
    }
    arguments
}

/// [`with_store`] for a read of the catalog. For `everyone` that is the
/// system's own, which an account has no store of its own for.
fn with_catalog(arguments: Vec<String>, programs: &Programs, everyone: bool) -> Vec<String> {
    if programs.store.is_none() && everyone {
        let mut arguments = arguments;
        arguments.push("--package-root".to_string());
        arguments.push(SYSTEM_STORE.to_string());
        return arguments;
    }
    with_store(arguments, programs)
}

/// `--approve NAME=DIGEST` for each recipe the person was asked about: the
/// `approval` of `recipe info --json`, which covers the recipe, its pins, its
/// base and its modules. Recipe starts nothing when a recipe that would run has
/// another digest, or is not named.
fn seen(context: &Context) -> Vec<String> {
    context
        .approvals
        .iter()
        .flat_map(|(name, digest)| ["--approve".to_string(), format!("{name}={digest}")])
        .collect()
}

/// `--system` in front of the command, as `RecipeClient::lead` puts it.
fn system(everyone: bool, arguments: &[&str]) -> Vec<String> {
    let mut words = Vec::with_capacity(arguments.len() + 1);
    if everyone {
        words.push("--system".to_string());
    }
    words.extend(arguments.iter().map(|word| (*word).to_string()));
    words
}

fn words(arguments: &[&str]) -> Vec<String> {
    arguments.iter().map(|word| (*word).to_string()).collect()
}

fn keep_words(keep: Keep) -> Vec<String> {
    match keep {
        Keep::On => vec!["--keep".to_string()],
        Keep::Off => vec!["--no-keep".to_string()],
        Keep::AsIs => Vec::new(),
    }
}

fn read(program: &Path, arguments: Vec<String>, reading: Single, limit: Duration) -> Prepared {
    let mut command = vec![program.display().to_string()];
    command.extend(arguments);
    Prepared::Read(Read::one(reading, command, limit))
}

fn run(
    call: &Call,
    programs: &Programs,
    arguments: Vec<String>,
    title: String,
    events: EventSink,
    stoppable: bool,
) -> Prepared {
    let mut command = vec![programs.recipe.display().to_string()];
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

/// `recipe.read`: the file the `Recipe:` line of `recipe info` names. A name
/// that was asked for never becomes a path on its own; only the path Recipe
/// printed is opened.
pub(super) fn file_behind_info(argv: &[String], stdout: &str) -> Result<Value, Failure> {
    let text = without_colour(stdout);
    let path = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("Recipe:"))
        .map(str::trim)
        .filter(|path| path.starts_with('/'));
    let Some(path) = path else {
        return Err(failed("`recipe info` did not say which file it is.").with_command(argv));
    };
    // Only a regular file, at most 1 MiB, opened without blocking; a symbolic
    // link is fine when it leads to one.
    let bytes = super::read_regular(Path::new(path)).map_err(|error| {
        failed(format!(
            "`recipe info` named {path}, which cannot be read: {error}"
        ))
        .with_command(argv)
    })?;
    let contents = String::from_utf8_lossy(&bytes).into_owned();
    Ok(Value::String(contents))
}

/// The text without the colour escapes `recipe info` writes for a terminal.
fn without_colour(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '\u{1b}' {
            plain.push(character);
            continue;
        }
        // `ESC [ 1 ; 31 m`: the parameters, then one letter.
        if characters.next() != Some('[') {
            continue;
        }
        for parameter in characters.by_ref() {
            if parameter.is_ascii_alphabetic() {
                break;
            }
        }
    }
    plain
}
