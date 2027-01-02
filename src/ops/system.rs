//! The release, system, services, logs, disks and network operations of
//! recweb's docs/how-it-works.md, section 2.2: the commands they run, and the
//! program's own answers built from what those commands and the files say. Behind the feature `system`.

use crate::host::{self, Init};
use crate::openrc;
use crate::ops::{
    self, firewalld, bad_request, failed, readable, tool, wrong, Answer, Argument, Call, Context, Ctx, Kind,
    Op, Prepared, Read, Schema, Single, Trouble, Who, READ_LIMIT,
};
use crate::wire::{By, EventSink, Failure, RunTask};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub static OPS: &[Op] = &[
    // recboot's own answer: schema 2 (`recboot status --json`). The EFI system
    // partition may be mounted so that only root reads it, so `Who::Best`.
    Op {
        name: "recboot.status",
        arguments: &[],
        who: Who::Best,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "release.check",
        arguments: &[],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "release.known",
        arguments: &[],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "release.apply",
        arguments: &[
            Argument::new("reinstall", Kind::Flag).optional(),
            Argument::new("allow_no_unlock", Kind::Flag).optional(),
        ],
        who: Who::Root,
        answer: Answer::Run {
            events: EventSink::Stdout,
            stoppable: false,
        },
        changes: true,
        build,
    },
    Op {
        name: "system.about",
        arguments: &[],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "system.who",
        arguments: &[],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "system.restart",
        arguments: &[],
        who: Who::Root,
        answer: Answer::Json,
        changes: true,
        build,
    },
    Op {
        name: "services.list",
        arguments: &[Argument::new("port_used", PORT_NUMBER).optional()],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    // For the tool `system`: the same services and states, without what makes
    // systemd read every unit file it has.
    Op {
        name: "services.states",
        arguments: &[Argument::new("enabled", Kind::Flag).optional()],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "services.do",
        arguments: &[Argument::new("action", ACTION), Argument::new("unit", UNIT)],
        who: Who::Root,
        answer: Answer::Json,
        changes: true,
        build,
    },
    Op {
        name: "logs.read",
        arguments: &[
            Argument::new("unit", UNIT).optional(),
            Argument::new("priority", PRIORITY).optional(),
            Argument::new("since", SINCE).optional(),
            Argument::new("text", Kind::Text).optional(),
            Argument::new("before", CURSOR).optional(),
            Argument::new("after", CURSOR).optional(),
        ],
        who: Who::Best,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "disks.read",
        arguments: &[],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "network.read",
        arguments: &[],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    // recfirewall's own answers, the errors too: an answer with `error`.
    Op {
        name: "firewall.read",
        arguments: &[],
        who: Who::Best,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "firewall.check",
        arguments: &[
            Argument::new("port", FIREWALL_PORT).optional(),
            Argument::new("from", FIREWALL_ADDRESS).optional(),
        ],
        who: Who::Best,
        answer: Answer::Json,
        changes: false,
        build,
    },
    // `change --preview`, which needs no rights and changes nothing.
    Op {
        name: "firewall.preview",
        arguments: &[
            Argument::new("action", FIREWALL_ACTION).optional(),
            Argument::new("port", FIREWALL_PORT).optional(),
            Argument::new("from", FIREWALL_FROM).optional(),
            Argument::new("why", Kind::Other(firewall_why)).optional(),
        ],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "firewall.change",
        arguments: &[
            Argument::new("action", FIREWALL_ACTION).optional(),
            Argument::new("port", FIREWALL_PORT).optional(),
            Argument::new("from", FIREWALL_FROM).optional(),
            Argument::new("why", Kind::Other(firewall_why)).optional(),
            Argument::new("preview", Kind::Flag).optional(),
        ],
        who: Who::Root,
        answer: Answer::Json,
        changes: true,
        build,
    },
];

/// Apart from [`OPS`]: it runs a subcommand of recmcp's own, so only recmcp
/// takes it.
pub static PUT_RECIPE: &[Op] = &[Op {
    name: "recipes.put",
    arguments: &[
        Argument::new("name", Kind::Source),
        Argument::new("text", Kind::Other(check_recipe_text)),
    ],
    who: Who::Root,
    answer: Answer::Json,
    changes: true,
    build,
}];

/// The longest recipe `recipes.put` takes. The largest of the system's own is
/// 18 KB, and the text goes in one request of the helper, which takes 64 KiB.
pub const RECIPE_TEXT_MOST: usize = 24 * 1024;

/// What is wrong with the text of a recipe for the system's own recipe folder,
/// as far as can be seen without reading it as a recipe: Recipe does that when
/// it installs it, in its own confinement.
pub fn recipe_text_fault(text: &str) -> Option<String> {
    if text.len() > RECIPE_TEXT_MOST {
        Some(format!("is longer than {} KiB", RECIPE_TEXT_MOST / 1024))
    } else if text.contains('\0') {
        Some("holds a NUL byte".to_string())
    } else if !text.contains("RECIPE_API") {
        Some("names no RECIPE_API, which every recipe declares first".to_string())
    } else {
        None
    }
}

/// A recipe's name in the system's own recipe folder: a source name that is
/// no hidden file.
pub fn is_recipe_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && !name.starts_with('.')
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte)
        })
}

fn check_recipe_text(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| wrong(op, argument, "the recipe's text"))?;
    match recipe_text_fault(text) {
        Some(fault) => Err(bad_request(format!("The recipe {fault}."))),
        None => Ok(Value::String(text.to_string())),
    }
}

// What only these rows hold, beside the kinds every program has.
const UNIT: Kind = Kind::Other(unit);
const FIREWALL_ACTION: Kind = Kind::Other(firewall_action);
const FIREWALL_PORT: Kind = Kind::Other(firewall_port);
const FIREWALL_FROM: Kind = Kind::Other(firewall_from);
const FIREWALL_ADDRESS: Kind = Kind::Other(firewall_address);
const PORT_NUMBER: Kind = Kind::Other(port_number);
const ACTION: Kind = Kind::Other(action);
const PRIORITY: Kind = Kind::Other(priority);
const SINCE: Kind = Kind::Other(since);
const CURSOR: Kind = Kind::Other(cursor);

fn unit(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| wrong(op, argument, "a unit"))?;
    if !unit_name(text) {
        return Err(bad_request(format!("`{text}` is not a unit.")));
    }
    Ok(Value::String(text.into()))
}

// What recfirewall is given. It says what is wrong with a value in its own words,
// with what to do next, so these only keep a value from being anything but one
// word of the command line: the two that stand alone there never begin with `-`,
// the others go as `--name=value`.
fn firewall_action(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    value
        .as_str()
        .filter(|text| !text.starts_with('-') && readable(text, 32))
        .map(|text| Value::String(text.into()))
        .ok_or_else(|| wrong(op, argument, "`open` or `close`"))
}

fn firewall_port(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    value
        .as_str()
        .filter(|text| {
            !text.starts_with('-')
                && text.len() <= 32
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"/-".contains(&byte))
        })
        .map(|text| Value::String(text.into()))
        .ok_or_else(|| wrong(op, argument, "a port and its protocol, as `8443/tcp`"))
}

fn firewall_address(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    value
        .as_str()
        .filter(|text| !text.starts_with('-') && readable(text, 128))
        .map(|text| Value::String(text.into()))
        .ok_or_else(|| wrong(op, argument, "one address"))
}

/// A word or a list of addresses, as a list.
fn firewall_from(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let list = match value {
        Value::Array(list) => list.iter().collect(),
        one => vec![one],
    };
    list.into_iter()
        .map(|each| {
            firewall_address(op, argument, each)
                .map_err(|_| wrong(op, argument, "a word or a list of addresses"))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

fn firewall_why(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    value
        .as_str()
        .filter(|text| readable(text, 1024))
        .map(|text| Value::String(text.into()))
        .ok_or_else(|| wrong(op, argument, "one line of at most 1024 bytes"))
}

fn port_number(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let number = value
        .as_u64()
        .ok_or_else(|| wrong(op, argument, "a port number"))?;
    let number = u16::try_from(number)
        .ok()
        .filter(|number| *number != 0)
        .ok_or_else(|| wrong(op, argument, "a port number"))?;
    Ok(Value::from(number))
}

fn action(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    match value.as_str() {
        Some(action @ ("start" | "stop" | "restart" | "enable" | "disable")) => {
            Ok(Value::String(action.into()))
        }
        _ => Err(wrong(
            op,
            argument,
            "`start`, `stop`, `restart`, `enable` or `disable`",
        )),
    }
}

fn priority(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let number = value
        .as_u64()
        .ok_or_else(|| wrong(op, argument, "a priority from 0 to 7"))?;
    if number > 7 {
        return Err(wrong(op, argument, "a priority from 0 to 7"));
    }
    Ok(Value::from(number))
}

fn since(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| wrong(op, argument, "a time"))?;
    if !readable(text, 128) || text.is_empty() {
        return Err(bad_request(format!("`{text}` is not a time.")));
    }
    Ok(Value::String(text.into()))
}

fn cursor(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| wrong(op, argument, "a cursor"))?;
    if !readable(text, 512) || text.starts_with('-') || text.contains(char::is_whitespace) {
        return Err(bad_request(format!("`{text}` is not a cursor.")));
    }
    Ok(Value::String(text.into()))
}

/// A unit as `systemctl` writes it. It is always given after `--`, and a unit
/// is never a word systemd reads as an option.
pub(crate) fn unit_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 256
        && !text.starts_with('-')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"@._:-+\\".contains(&byte))
}

/// recweb's own answers of its docs/how-it-works.md, section 2.2.
#[derive(Debug)]
enum Own {
    /// `ab`: two roots or one, from `Programs::ab`.
    About {
        ab: bool,
    },
    Who,
    Services,
    /// `enabled`: ask whether the services in use start with the computer.
    ServiceStates {
        enabled: bool,
    },
    Logs(LogQuery),
    Disks,
    Network,
}

/// One of them, and the port this page is served on, for `carries_page`.
#[derive(Debug)]
struct Composed {
    own: Own,
    port_used: Option<u16>,
}

impl ops::Own for Composed {
    fn compose(&self, read: &Ctx) -> Result<Value, Failure> {
        compose(&self.own, read, self.port_used)
    }
}

fn build(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    if call.text("before").is_some() && call.text("after").is_some() {
        return Err(bad_request(
            "`logs.read` reads older lines before a cursor, or newer ones after it, not both.",
        ));
    }
    let programs = &Programs::read(context);
    let port_used = call.number("port_used");
    let own = |own: Own| Prepared::Read(Read::own(Composed { own, port_used }));
    let task = match call.name() {
        // recupdate prints `schema` 1 (recupdate/src/check.rs).
        "recboot.status" => read(
            &programs.recboot,
            words(&["status", "--json"]),
            Single::Json(Schema::Version(2)),
        ),
        "release.check" => updates(&programs.recupdate, &["check", "--json"], None),
        // What recupdate says without the network, beside the release file.
        "release.known" => updates(
            &programs.recupdate,
            &["check", "--offline", "--json"],
            Some(programs.release_file.clone()),
        ),
        "release.apply" => run(
            call,
            &programs.recupdate,
            {
                let mut arguments = words(&["apply", "--json", "--stop-on-stdin-close"]);
                if call.flag("reinstall") {
                    arguments.push("--reinstall".to_string());
                }
                if call.flag("allow_no_unlock") {
                    arguments.push("--allow-initramfs-without-unlock".to_string());
                }
                arguments
            },
            if call.flag("reinstall") {
                "Installing the release again into the running system"
            } else {
                "Installing the newest release into the running system"
            }
            .to_string(),
            EventSink::Stdout,
            true,
        ),
        "system.about" => own(Own::About { ab: programs.ab }),
        "system.who" => own(Own::Who),
        "system.restart" => read(&programs.reboot, Vec::new(), Single::Nothing),
        "services.list" => own(Own::Services),
        "services.states" => own(Own::ServiceStates {
            enabled: call.flag("enabled"),
        }),
        "services.do" => {
            let action = call.text("action").unwrap_or_default();
            let unit = call.text("unit").unwrap_or_default();
            let command = if host::init() == Init::Openrc {
                // The name begins with a letter, a digit or `_`.
                let name = openrc::name_of(unit).ok_or_else(|| {
                    bad_request(format!("`{unit}` is no name of a service here."))
                })?;
                let (program, arguments) = match action {
                    "enable" => ("rc-update", ["add", name, "default"].to_vec()),
                    "disable" => ("rc-update", ["del", name, "default"].to_vec()),
                    _ => ("rc-service", vec![name, action]),
                };
                let mut command = vec![tool(program)];
                command.extend(words(&arguments));
                command
            } else {
                // `--` keeps a unit from ever being read as an option.
                let mut command = vec![tool("systemctl")];
                command.extend(words(&[action, "--", unit]));
                command
            };
            Prepared::Read(Read::lasting(command, READ_LIMIT))
        }
        "logs.read" => own(Own::Logs(LogQuery {
            unit: call.text("unit").map(str::to_string),
            priority: call.number("priority"),
            since: call.text("since").map(str::to_string),
            text: call.text("text").map(str::to_string),
            before: call.text("before").map(str::to_string),
            after: call.text("after").map(str::to_string),
        })),
        "disks.read" => own(Own::Disks),
        "network.read" if firewalld::instead() => firewalld::read_network(),
        "network.read" => own(Own::Network),
        "firewall.read" => firewall(&programs.recfirewall, words(&["state"]), READ_LIMIT),
        "firewall.check" => {
            let mut arguments = words(&["check"]);
            if let Some(from) = call.text("from") {
                arguments.push(format!("--from={from}"));
            }
            if let Some(port) = call.text("port") {
                arguments.push(port.to_string());
            }
            firewall(&programs.recfirewall, arguments, READ_LIMIT)
        }
        "firewall.preview" => firewall(
            &programs.recfirewall,
            firewall_change(call, true),
            READ_LIMIT,
        ),
        "firewall.change" => firewall(
            &programs.recfirewall,
            firewall_change(call, call.flag("preview")),
            FIREWALL_LIMIT,
        ),
        // recmcp itself writes it, run by root's helper; `--` keeps a text from
        // ever being read as an option.
        "recipes.put" => {
            let name = call.text("name").unwrap_or_default();
            if !is_recipe_name(name) {
                return Err(bad_request(format!(
                    "`{name}` is no name for a recipe of the system's own."
                )));
            }
            read(
                // The running one: an older /usr/bin/recmcp may lack
                // `put-recipe`. In root's helper it is the program of the sudo
                // rule, which root alone can replace.
                crate::program(),
                words(&[
                    "put-recipe",
                    "--",
                    name,
                    call.text("text").unwrap_or_default(),
                ]),
                Single::Nothing,
            )
        }
        other => return Err(bad_request(format!("`{other}` has no system command."))),
    };
    Ok(task)
}

/// How long a change has. recfirewall waits up to 90 seconds each for another
/// change, for its service and for the load, and puts the file back when the
/// rules do not come into force: it is not to be cut off in the middle.
const FIREWALL_LIMIT: Duration = Duration::from_secs(300);

/// The arguments of `recfirewall change`. The action and the port stand by
/// themselves, the rest as one word each.
fn firewall_change(call: &Call, preview: bool) -> Vec<String> {
    let mut arguments = words(&["change"]);
    for name in ["action", "port"] {
        if let Some(word) = call.text(name) {
            arguments.push(word.to_string());
        }
    }
    let from = call.texts("from");
    if !from.is_empty() {
        arguments.push(format!("--from={}", from.join(",")));
    }
    if let Some(why) = call.text("why") {
        arguments.push(format!("--why={why}"));
    }
    if preview {
        arguments.push("--preview".to_string());
    }
    // An agent's change may come through root's helper, which is in no AI's
    // mark, so who asks is said here.
    arguments.push(format!(
        "--by={}",
        if call.by() == By::Agent {
            "agent"
        } else {
            "person"
        }
    ));
    arguments
}

/// One run of recfirewall with `--json`. What it answers is the answer, also
/// when that is an error: `{"error": {...}}`, with what to do next.
#[derive(Debug)]
struct Recfirewall {
    command: Vec<String>,
}

impl ops::Own for Recfirewall {
    fn compose(&self, read: &Ctx) -> Result<Value, Failure> {
        let out = read
            .try_words(&self.command)
            .map_err(Trouble::into_failure)?;
        match serde_json::from_str::<Value>(&out.stdout) {
            Ok(answer @ Value::Object(_)) if out.success() || answer.get("error").is_some() => {
                Ok(answer)
            }
            _ if out.success() => {
                Err(failed("recfirewall gave no answer that can be read.")
                    .with_command(&self.command))
            }
            _ => Err(ops::what_it_said(&out)),
        }
    }

    fn programs(&self) -> Vec<&str> {
        self.command
            .first()
            .map(String::as_str)
            .into_iter()
            .collect()
    }
}

fn firewall(program: &Path, mut arguments: Vec<String>, limit: Duration) -> Prepared {
    // Before anything that stands by itself, so that none of those is read as it.
    arguments.insert(1, "--json".to_string());
    let mut command = vec![program.display().to_string()];
    command.extend(arguments);
    Prepared::Read(Read::own_within(Recfirewall { command }, limit))
}

pub(crate) fn words(arguments: &[&str]) -> Vec<String> {
    arguments.iter().map(|word| (*word).to_string()).collect()
}

fn read(program: &Path, arguments: Vec<String>, reading: Single) -> Prepared {
    let mut command = vec![program.display().to_string()];
    command.extend(arguments);
    Prepared::Read(Read::one(reading, command, READ_LIMIT))
}

fn run(
    call: &Call,
    program: &Path,
    arguments: Vec<String>,
    title: String,
    events: EventSink,
    stoppable: bool,
) -> Prepared {
    let mut command = vec![program.display().to_string()];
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

/// What a `logs.read` asks for, checked.
#[derive(Debug)]
pub(crate) struct LogQuery {
    pub(crate) unit: Option<String>,
    pub(crate) priority: Option<u16>,
    pub(crate) since: Option<String>,
    pub(crate) text: Option<String>,
    pub(crate) before: Option<String>,
    pub(crate) after: Option<String>,
}

/// Lines in one page of the journal.
pub(crate) const PAGE: usize = 200;

/// How many more lines than a page are read when older lines are asked for by
/// time: room for the entries of the cursor's own moment that are newer than it.
const SLACK: usize = 200;

/// The command of `logs.read`, in journalctl's own options.
///
/// journalctl refuses `--since` together with `--cursor` or `--after-cursor`,
/// and has no option for older lines. The order it writes in is always asked
/// for: left to itself, `-n` writes oldest first, but with `--grep` it implies
/// `--reverse`, with a cursor too (systemd 257 and 262). So:
/// - Newer lines (`after`): `--after-cursor=C --lines=+200`, the first 200
///   behind the cursor, oldest first; `--grep` implies nothing with `+`.
///   `--since` is left out: what is newer than a line that passed it passes
///   too. `--boot` stays, journalctl takes it with a cursor.
/// - Everything else is read backwards, `--reverse`, and `logs` turns the page
///   round to oldest first:
///   - First page: the filters and `-n 200`.
///   - Older lines (`before`), with no time filter or with `boot`:
///     `--cursor=C -n 201`, which starts with the cursor's own entry.
///   - Older lines with a time filter: `--since=X --until=@SECONDS.MICROS`,
///     where the moment is the cursor entry's own (`until`, from
///     [`cursor_moment`]), with [`SLACK`] lines more; `logs` drops everything
///     up to and including the cursor's entry.
fn log_command(query: &LogQuery, until: Option<&str>) -> Vec<String> {
    let mut arguments = vec![
        tool("journalctl"),
        "--output=json".to_string(),
        "--no-pager".to_string(),
        // Fields over 4096 bytes are `null` in JSON output without it.
        "--all".to_string(),
    ];
    if let Some(unit) = &query.unit {
        arguments.push(format!("--unit={unit}"));
    }
    if let Some(priority) = query.priority {
        arguments.push(format!("--priority={priority}"));
    }
    let with_cursor = query.after.is_some() || (query.before.is_some() && until.is_none());
    match query.since.as_deref() {
        // This start-up: what the Logs page calls "This start-up".
        Some("boot") => arguments.push("--boot".to_string()),
        Some("previous") => arguments.push("--boot=-1".to_string()),
        Some(since) if since.starts_with("start:-") => {
            if let Ok(n) = since["start:-".len()..].parse::<u32>() {
                if (1..=1000).contains(&n) {
                    arguments.push(format!("--boot=-{n}"));
                }
            }
        }
        // One word, `--since=-1h`, so that a leading `-` is a value.
        Some(since) if !with_cursor => arguments.push(format!("--since={since}")),
        _ => {}
    }
    if let Some(text) = &query.text {
        // journalctl reads `--grep` as a regular expression; the page's text
        // is what the line contains.
        arguments.push(format!("--grep={}", literal(text)));
    }
    if let Some(after) = &query.after {
        arguments.push(format!("--after-cursor={after}"));
        arguments.push(format!("--lines=+{PAGE}"));
        return arguments;
    }
    let mut count = PAGE;
    if let Some(before) = &query.before {
        match until {
            Some(until) => {
                arguments.push(format!("--until={until}"));
                count += 1 + SLACK;
            }
            None => {
                arguments.push(format!("--cursor={before}"));
                count += 1;
            }
        }
    }
    arguments.push("--reverse".to_string());
    arguments.push("-n".to_string());
    arguments.push(count.to_string());
    arguments
}

/// The time of the entry a cursor names, as microseconds since 1970: asked of
/// the journal itself, with no filter.
fn cursor_moment(ctx: &Ctx, cursor: &str) -> Result<u64, Failure> {
    let journalctl = tool("journalctl");
    let at = format!("--cursor={cursor}");
    let out = ctx.run(&[
        journalctl.as_str(),
        "--output=json",
        "--no-pager",
        "--reverse",
        at.as_str(),
        "-n",
        "1",
    ])?;
    first_entry(&out.stdout)
        .map(|(_, micros)| micros)
        .ok_or_else(|| failed("The journal has no entry at that cursor any more."))
}

/// The cursor and the moment of the journal's last entry, of any sender and
/// importance. None for an empty journal; where the journal cannot be read,
/// the reading of the lines says so.
fn last_entry(ctx: &Ctx) -> Option<(String, u64)> {
    let journalctl = tool("journalctl");
    let out = ctx
        .run(&[
            journalctl.as_str(),
            "--output=json",
            "--no-pager",
            // The cursor and the time come with any field; the text is not needed.
            "--output-fields=PRIORITY",
            "-n",
            "1",
        ])
        .ok()?;
    first_entry(&out.stdout)
}

/// The cursor and the moment, in microseconds since 1970, of the first entry
/// in what journalctl wrote.
fn first_entry(said: &str) -> Option<(String, u64)> {
    let entry = said
        .lines()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())?;
    let text = |name: &str| entry.get(name).and_then(Value::as_str);
    Some((
        text("__CURSOR")?.to_string(),
        text("__REALTIME_TIMESTAMP")?.parse().ok()?,
    ))
}

/// The text as a regular expression that matches itself.
fn literal(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        if "\\^$|?*+()[]{}.".contains(character) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

// ------------------------------------------------------------- the answers

fn compose(own: &Own, read: &Ctx, port_used: Option<u16>) -> Result<Value, Failure> {
    match own {
        Own::About { ab } => about(read, *ab),
        Own::Who => who(read),
        Own::Services => services(read, port_used),
        Own::ServiceStates { enabled } => service_states(read, *enabled),
        Own::Logs(query) => logs(read, query),
        Own::Disks => disks(read),
        Own::Network => network(read),
    }
}

fn value<T: Serialize>(it: T) -> Result<Value, Failure> {
    serde_json::to_value(it)
        .map_err(|error| failed(format!("recweb could not write its answer: {error}")))
}

// --------------------------------------------------------------- system.about

/// What `systemctl` is told, to list the services that are failed now.
pub(crate) const FAILED_SERVICES: [&str; 5] = [
    "list-units",
    "--type=service",
    "--state=failed",
    "--output=json",
    "--no-pager",
];

/// The names in that list.
pub(crate) fn failed_units(said: &str) -> Vec<String> {
    let listed: Vec<Value> = serde_json::from_str(said.trim()).unwrap_or_default();
    listed
        .iter()
        .filter_map(|unit| unit.get("unit").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

fn about(read: &Ctx, ab: bool) -> Result<Value, Failure> {
    let failed = if host::init() == Init::Openrc {
        failed_on_openrc(crashed(read).unwrap_or_default())
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    } else {
        let systemctl = tool("systemctl");
        let mut listed = vec![systemctl.as_str()];
        listed.extend(FAILED_SERVICES);
        read.run(&listed)
            .map(|out| failed_units(&out.stdout))
            .unwrap_or_default()
    };
    let memory = meminfo();
    let about = About {
        host: file("/etc/hostname")
            .map(|text| text.trim().to_string())
            .filter(|name| !name.is_empty())
            .or_else(|| file("/proc/sys/kernel/hostname").map(|text| text.trim().to_string()))
            .unwrap_or_default(),
        os: operating_system(),
        // Two when recab's marker or its installation record is there, as
        // `releaseInstaller()` decides; `--dev` names it with RECWEB_AB.
        roots: if ab { 2 } else { 1 },
        kernel: file("/proc/sys/kernel/osrelease")
            .map(|text| text.trim().to_string())
            .unwrap_or_default(),
        uptime_secs: file("/proc/uptime")
            .and_then(|text| {
                text.split_whitespace()
                    .next()
                    .and_then(|first| first.parse::<f64>().ok())
            })
            .unwrap_or(0.0) as u64,
        load: load(),
        cpus: std::thread::available_parallelism()
            .map(|count| count.get() as u32)
            .unwrap_or(1),
        memory: Memory {
            total: memory
                .get("MemTotal")
                .copied()
                .unwrap_or(0)
                .saturating_mul(1024),
            available: memory
                .get("MemAvailable")
                .copied()
                .or_else(|| {
                    let free = memory.get("MemFree").copied().unwrap_or(0);
                    let spare = memory.get("Buffers").copied().unwrap_or(0)
                        + memory.get("Cached").copied().unwrap_or(0);
                    Some(free + spare)
                })
                .unwrap_or(0)
                .saturating_mul(1024),
        },
        swap: Swap {
            total: memory
                .get("SwapTotal")
                .copied()
                .unwrap_or(0)
                .saturating_mul(1024),
            free: memory
                .get("SwapFree")
                .copied()
                .unwrap_or(0)
                .saturating_mul(1024),
        },
        failed,
    };
    value(about)
}

fn file(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// `/etc/os-release` as the pages name the system.
fn operating_system() -> Os {
    let mut os = Os {
        id: String::new(),
        name: String::new(),
        version: String::new(),
    };
    let Some(text) = file("/etc/os-release") else {
        return os;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"').trim_matches('\'');
        match key.trim() {
            "ID" => os.id = value.to_string(),
            "NAME" => os.name = value.to_string(),
            "VERSION" => os.version = value.to_string(),
            "VERSION_ID" if os.version.is_empty() => os.version = value.to_string(),
            _ => {}
        }
    }
    os
}

/// `/proc/meminfo`, in kilobytes.
fn meminfo() -> std::collections::HashMap<String, u64> {
    let mut values = std::collections::HashMap::new();
    let Some(text) = file("/proc/meminfo") else {
        return values;
    };
    for line in text.lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        if let Some(kilobytes) = rest
            .split_whitespace()
            .next()
            .and_then(|word| word.parse().ok())
        {
            values.insert(name.trim().to_string(), kilobytes);
        }
    }
    values
}

fn load() -> [f64; 3] {
    let mut load = [0.0; 3];
    let Some(text) = file("/proc/loadavg") else {
        return load;
    };
    for (index, word) in text.split_whitespace().take(3).enumerate() {
        load[index] = word.parse().unwrap_or(0.0);
    }
    load
}

// ----------------------------------------------------------------- system.who

/// One record of `/run/utmp`, as the C library lays it out on x86_64.
const UTMP_RECORD: usize = 384;
const USER_PROCESS: i16 = 7;

/// Who is signed in. The asking person's own sessions are listed like any other:
/// recweb's own sign-ins are not in these records, so there is no present
/// session of theirs to leave out, and a second terminal of theirs is worth
/// showing before a restart.
fn who(_read: &Ctx) -> Result<Value, Failure> {
    let mut others = if host::init() == Init::Openrc {
        // Nothing writes utmp there. The login service, elogind, keeps a file
        // for each session.
        from_elogind(Path::new("/run/systemd/sessions"))
    } else {
        from_utmp()
    };
    if let Some(others) = &mut others {
        others.sort_by_key(|entry| entry.since);
    }
    value(WhoElseList { others })
}

/// The sessions of people in elogind's files: not the login screen's, and not
/// one that was signed out of and still has a process running. None where the
/// folder cannot be read.
fn from_elogind(folder: &Path) -> Option<Vec<WhoElse>> {
    let mut others = Vec::new();
    for entry in std::fs::read_dir(folder).ok()?.flatten() {
        // The pipes beside the files are no regular files and are refused.
        let Ok(bytes) = ops::read_regular(&entry.path()) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let get = |key: &str| {
            text.lines()
                .filter_map(|line| line.split_once('='))
                .find(|(name, _)| *name == key)
                .map_or("", |(_, value)| value)
        };
        let user = get("USER");
        if user.is_empty() || get("CLASS") != "user" || get("STATE") == "closing" {
            continue;
        }
        // A session with no terminal and no host, as a desktop's, is told by
        // the program that signed it in.
        let from = ["REMOTE_HOST", "TTY", "SERVICE"]
            .into_iter()
            .map(get)
            .find(|value| !value.is_empty())
            .unwrap_or_default();
        others.push(WhoElse {
            user: user.to_string(),
            line: get("TTY").to_string(),
            from: from.to_string(),
            since: get("REALTIME").parse::<u64>().unwrap_or(0) / 1_000_000,
        });
    }
    Some(others)
}

/// The sessions in the login records themselves: the file is read and the
/// records are decoded here (`who` prints dates in the user's locale, and a
/// static program has no `getutxent`). An entry counts while its process is
/// still there. None where the file cannot be read.
fn from_utmp() -> Option<Vec<WhoElse>> {
    let mut bytes = None;
    for path in ["/run/utmp", "/var/run/utmp"] {
        match ops::read_regular(Path::new(path)) {
            Ok(found) => {
                bytes = Some(found);
                break;
            }
            Err(_) => continue,
        }
    }
    let mut others = Vec::new();
    for record in bytes?.as_chunks::<UTMP_RECORD>().0 {
        let kind = i16::from_ne_bytes([record[0], record[1]]);
        if kind != USER_PROCESS {
            continue;
        }
        let pid = i32::from_ne_bytes([record[4], record[5], record[6], record[7]]);
        if pid > 0 && !process_exists(pid) {
            continue;
        }
        let line = c_text(&record[8..40]);
        let user = c_text(&record[44..76]);
        let host = c_text(&record[76..332]);
        let seconds = i32::from_ne_bytes([record[340], record[341], record[342], record[343]]);
        if user.is_empty() {
            continue;
        }
        others.push(WhoElse {
            user,
            from: if host.is_empty() { line.clone() } else { host },
            line,
            since: u64::try_from(seconds).unwrap_or(0),
        });
    }
    Some(others)
}

/// The text of a NUL-padded field.
fn c_text(field: &[u8]) -> String {
    let end = field
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).trim().to_string()
}

fn process_exists(pid: i32) -> bool {
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

// -------------------------------------------------------------- services.list

/// Units whose stopping or disabling takes this page away: the SSH daemon
/// (the page may be reached through a tunnel), recweb itself, service and
/// socket, and NetworkManager, which keeps the network. The unit that listens on the page's port is
/// added where it can be told.
fn carries_by_name(unit: &str) -> bool {
    matches!(
        unit,
        "sshd.service"
            | "ssh.service"
            | "sshd.socket"
            | "ssh.socket"
            | "recweb.service"
            | "recweb.socket"
            | "NetworkManager.service"
    ) || firewalld::keeps(unit)
}

fn is_template(unit: &str) -> bool {
    unit.contains("@.")
}

/// The template an instance comes from: `getty@tty1.service` has
/// `getty@.service`.
fn template_of(unit: &str) -> Option<String> {
    let (name, rest) = unit.split_once('@')?;
    let (_, kind) = rest.rsplit_once('.')?;
    Some(format!("{name}@.{kind}"))
}

/// The services of OpenRC whose program is gone, though nobody stopped it.
/// `rc-status` says it, and ends with 1 and says nothing where there is none.
pub(crate) fn crashed(read: &Ctx) -> Result<BTreeSet<String>, Failure> {
    let program = tool("rc-status");
    let out = read
        .try_run(&[program.as_str(), openrc::CRASHED])
        .map_err(Trouble::into_failure)?;
    let none = out.code == 1 && out.stdout.trim().is_empty() && out.stderr.trim().is_empty();
    if !out.success() && !none {
        return Err(ops::what_it_said(&out));
    }
    Ok(out.stdout.split_whitespace().map(str::to_string).collect())
}

/// [`crashed`], for who is in no read of its own.
pub(crate) fn crashed_now() -> Result<BTreeSet<String>, Failure> {
    #[derive(Debug)]
    struct Crashed;
    impl ops::Own for Crashed {
        fn compose(&self, ctx: &Ctx) -> Result<Value, Failure> {
            Ok(serde_json::json!(crashed(ctx)?))
        }
    }
    let names = Read::own(Crashed).read()?;
    Ok(serde_json::from_value(names).unwrap_or_default())
}

/// The services of OpenRC that are failed now, and in which way.
pub(crate) fn failed_on_openrc(crashed: BTreeSet<String>) -> Vec<(String, &'static str)> {
    let failures = openrc::Failures::read(crashed);
    openrc::names()
        .into_iter()
        .filter_map(|name| match openrc::state(&name, &failures) {
            ("failed", how) => Some((name, how)),
            _ => None,
        })
        .collect()
}

/// [`services`] where OpenRC runs the system. No script runs for it.
fn services_on_openrc(read: &Ctx, port_used: Option<u16>) -> Result<Value, Failure> {
    let failures = openrc::Failures::read(crashed(read).unwrap_or_default());
    let listener =
        port_used.and_then(|port| listener_group(read, port, |last| last.starts_with("openrc.")));
    let services = openrc::names()
        .into_iter()
        .map(|name| {
            let (active, sub) = openrc::state(&name, &failures);
            Service {
                description: openrc::description(&name),
                active: active.to_string(),
                sub: sub.to_string(),
                enabled: openrc::enabled(&name).to_string(),
                carries_page: carries_by_name(&format!("{name}.service"))
                    || listener
                        .as_deref()
                        .and_then(|group| group.strip_prefix("openrc."))
                        == Some(name.as_str()),
                restarts: None,
                unit: name,
            }
        })
        .collect();
    value(ServicesList::Available {
        available: true,
        services,
    })
}

/// The services systemd has loaded, as `systemctl list-units` gives them.
fn loaded_units(read: &Ctx, systemctl: &str) -> Result<Vec<Value>, Failure> {
    let units = read.run(&[
        systemctl,
        "list-units",
        "--type=service",
        "--all",
        "--output=json",
        "--no-pager",
    ])?;
    Ok(serde_json::from_str(units.stdout.trim()).unwrap_or_default())
}

/// What `systemctl list-unit-files` says of the unit files with these names,
/// or of every one without names. systemd looks through all links for each
/// file it is asked about, which takes a millisecond or more.
fn file_states(read: &Ctx, systemctl: &str, names: &[&str]) -> BTreeMap<String, String> {
    let mut argv = vec![
        systemctl,
        "list-unit-files",
        "--type=service",
        "--output=json",
        "--no-pager",
        "--",
    ];
    argv.extend(names);
    let unit_files = read
        .run(&argv)
        .ok()
        .and_then(|out| serde_json::from_str::<Value>(out.stdout.trim()).ok())
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    let mut files: BTreeMap<String, String> = BTreeMap::new();
    for entry in &unit_files {
        let Some(unit) = entry
            .get("unit_file")
            .or_else(|| entry.get("unit"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        let state = entry
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        files.insert(unit.to_string(), state.to_string());
    }
    files
}

fn services(read: &Ctx, port_used: Option<u16>) -> Result<Value, Failure> {
    if host::init() == Init::Openrc {
        return services_on_openrc(read, port_used);
    }
    let systemctl = tool("systemctl");
    let listed = match loaded_units(read, &systemctl) {
        Ok(listed) => listed,
        Err(problem) => {
            return value(ServicesList::Missing {
                available: false,
                why: plain(&problem, "systemctl"),
            })
        }
    };
    let files = file_states(read, &systemctl, &[]);
    let enabled_of = |unit: &str| -> String {
        files
            .get(unit)
            .or_else(|| template_of(unit).and_then(|template| files.get(&template)))
            .cloned()
            .unwrap_or_else(|| "unknown".to_string())
    };
    let listener = port_used.and_then(|port| listener_unit(read, port));
    let carries = |unit: &str| carries_by_name(unit) || listener.as_deref() == Some(unit);

    let mut services: BTreeMap<String, Service> = BTreeMap::new();
    for entry in &listed {
        let Some(unit) = entry.get("unit").and_then(Value::as_str) else {
            continue;
        };
        if is_template(unit) {
            continue;
        }
        let text = |name: &str| {
            entry
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        // A name systemd only knows from a dependency, with no file: not a
        // service anyone can act on.
        if text("load") == "not-found" && !files.contains_key(unit) {
            continue;
        }
        services.insert(
            unit.to_string(),
            Service {
                description: text("description"),
                active: text("active"),
                sub: text("sub"),
                enabled: enabled_of(unit),
                carries_page: carries(unit),
                restarts: None,
                unit: unit.to_string(),
            },
        );
    }
    // Units that were never loaded are in the files only: inactive, and the
    // page can start them.
    let never: Vec<String> = files
        .keys()
        .filter(|unit| !is_template(unit) && !services.contains_key(*unit))
        .cloned()
        .collect();
    let descriptions = descriptions_of(read, &systemctl, &never);
    for unit in never {
        services.insert(
            unit.clone(),
            Service {
                description: descriptions.get(&unit).cloned().unwrap_or_default(),
                active: "inactive".to_string(),
                sub: "dead".to_string(),
                enabled: enabled_of(&unit),
                carries_page: carries(&unit),
                restarts: None,
                unit,
            },
        );
    }
    for (unit, restarts) in restarts_of(read, &systemctl) {
        if let Some(service) = services.get_mut(&unit) {
            service.restarts = Some(restarts);
        }
    }
    value(ServicesList::Available {
        available: true,
        services: services.into_values().collect(),
    })
}

/// What [`service_states`] says of a service whose `enabled` was not asked.
const NOT_ASKED: &str = "not-asked";
/// From how many names on systemd is asked about every unit file at once: a
/// command line has a limit.
const MANY_NAMES: usize = 2000;

/// The same services as [`services`], with the same states and restarts, in a
/// fraction of the time: the names of the unit files come from the folders, and
/// a service that was never loaded has no description. With `enabled`, systemd
/// is asked about the services that are in use and those that any link names;
/// every other one says [`NOT_ASKED`] and is not `enabled`. Where the folders do
/// not tell it for certain, this is [`services`].
fn service_states(read: &Ctx, enabled: bool) -> Result<Value, Failure> {
    if host::init() == Init::Openrc {
        return services_on_openrc(read, None);
    }
    let systemctl = tool("systemctl");
    let listed = match loaded_units(read, &systemctl) {
        Ok(listed) => listed,
        Err(problem) => {
            return value(ServicesList::Missing {
                available: false,
                why: plain(&problem, "systemctl"),
            })
        }
    };
    let Some(files) = UnitFiles::read(read, &systemctl) else {
        return services(read, None);
    };
    let mut services: BTreeMap<String, Service> = BTreeMap::new();
    for entry in &listed {
        let text = |name: &str| {
            entry
                .get(name)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };
        let unit = text("unit");
        if unit.is_empty() || is_template(&unit) {
            continue;
        }
        let file = files.of(&unit);
        match text("load").as_str() {
            "not-found" if !files.names.contains(&unit) => continue,
            // systemd has a file that is not here: it was removed since, or
            // this program sees other folders than systemd does.
            "loaded" if file.is_none() => return self::services(read, None),
            _ => {}
        }
        services.insert(
            unit.clone(),
            Service {
                description: text("description"),
                active: text("active"),
                sub: text("sub"),
                enabled: NOT_ASKED.to_string(),
                carries_page: carries_by_name(&unit),
                restarts: None,
                unit,
            },
        );
    }
    for unit in files.names.iter().filter(|unit| !is_template(unit)) {
        services.entry(unit.clone()).or_insert_with(|| Service {
            description: String::new(),
            active: "inactive".to_string(),
            sub: "dead".to_string(),
            enabled: NOT_ASKED.to_string(),
            carries_page: carries_by_name(unit),
            restarts: None,
            unit: unit.clone(),
        });
    }
    if enabled {
        let asked: BTreeMap<String, Option<String>> = services
            .values()
            .filter(|service| match service.active.as_str() {
                "inactive" => files
                    .of(&service.unit)
                    .is_some_and(|file| files.linked.contains(file)),
                _ => service.sub != "exited",
            })
            .map(|service| {
                (
                    service.unit.clone(),
                    files.of(&service.unit).map(str::to_string),
                )
            })
            .collect();
        let names: BTreeSet<&str> = asked.values().flatten().map(String::as_str).collect();
        let names: Vec<&str> = names.into_iter().collect();
        let states = match names.len() {
            0 => BTreeMap::new(),
            1..MANY_NAMES => file_states(read, &systemctl, &names),
            _ => file_states(read, &systemctl, &[]),
        };
        for (unit, file) in &asked {
            if let Some(service) = services.get_mut(unit) {
                let state = file.as_ref().and_then(|file| states.get(file));
                service.enabled = state.cloned().unwrap_or_else(|| "unknown".to_string());
            }
        }
    }
    for (unit, restarts) in restarts_of(read, &systemctl) {
        if let Some(service) = services.get_mut(&unit) {
            service.restarts = Some(restarts);
        }
    }
    value(ServicesList::Available {
        available: true,
        services: services.into_values().collect(),
    })
}

/// The service files in systemd's folders, by name.
struct UnitFiles {
    /// Every name `systemctl list-unit-files` has.
    names: BTreeSet<String>,
    /// Every name that a link in one of the folders has or points to, with its
    /// template. A service is `enabled` through such a link, so systemd is asked
    /// about all of these, also where the link means something else.
    linked: BTreeSet<String>,
}

impl UnitFiles {
    /// None where a folder cannot be read, or systemd does not say which it has.
    fn read(read: &Ctx, systemctl: &str) -> Option<UnitFiles> {
        let out = read
            .run(&[systemctl, "show", "--property=UnitPath", "--no-pager"])
            .ok()?;
        let folders: Vec<&str> = out
            .stdout
            .trim()
            .strip_prefix("UnitPath=")?
            .split(' ')
            .collect();
        // A folder with an odd name is quoted.
        if folders
            .iter()
            .any(|folder| !folder.starts_with('/') || folder.contains('\\'))
        {
            return None;
        }
        let mut found = UnitFiles {
            names: BTreeSet::new(),
            linked: BTreeSet::new(),
        };
        for folder in folders.into_iter().map(Path::new) {
            for (name, kind) in names_in(folder)? {
                if kind.is_symlink() {
                    found.link(folder, &name)?;
                } else if kind.is_dir() {
                    // `.wants`, `.requires` and the like.
                    let links = folder.join(&name);
                    for (name, kind) in names_in(&links)? {
                        if kind.is_symlink() {
                            found.link(&links, &name)?;
                        }
                    }
                }
                if is_service_file(&name) && (kind.is_file() || kind.is_symlink()) {
                    found.names.insert(name);
                }
            }
        }
        Some(found)
    }

    /// Keep the name of a link and of what it points to. None where the link
    /// cannot be read.
    fn link(&mut self, folder: &Path, name: &str) -> Option<()> {
        let behind = std::fs::read_link(folder.join(name)).ok()?;
        let behind = behind
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        for name in behind.into_iter().chain([name.to_string()]) {
            self.linked.extend(template_of(&name));
            self.linked.insert(name);
        }
        Some(())
    }

    /// The file that tells whether a service is enabled: its own, or that of
    /// its template.
    fn of(&self, unit: &str) -> Option<&str> {
        self.names
            .get(unit)
            .or_else(|| self.names.get(&template_of(unit)?))
            .map(String::as_str)
    }
}

/// What a folder holds, and nothing where there is no such folder. None where
/// it cannot be read.
fn names_in(folder: &Path) -> Option<Vec<(String, std::fs::FileType)>> {
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Some(Vec::new())
        }
        Err(_) => return None,
    };
    entries
        .map(|entry| {
            let entry = entry.ok()?;
            Some((
                entry.file_name().to_string_lossy().into_owned(),
                entry.file_type().ok()?,
            ))
        })
        .collect()
}

/// Whether systemd takes a file of this name for a service: it passes over
/// every other.
fn is_service_file(name: &str) -> bool {
    name.len() < 256
        && !name.starts_with('@')
        && name.strip_suffix(".service").is_some_and(|stem| {
            !stem.is_empty()
                && stem
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"@:-_.\\".contains(&byte))
        })
}

/// How often systemd restarted each loaded service by itself, where it did.
fn restarts_of(read: &Ctx, systemctl: &str) -> Vec<(String, u64)> {
    let Ok(out) = read.run(&[
        systemctl,
        "show",
        "--property=Id",
        "--property=NRestarts",
        "--no-pager",
        "--",
        "*.service",
    ]) else {
        return Vec::new();
    };
    out.stdout
        .split("\n\n")
        .filter_map(|unit| {
            let line = |key: &str| unit.lines().find_map(|line| line.strip_prefix(key));
            let restarts = line("NRestarts=")?.parse().ok().filter(|restarts| *restarts > 0)?;
            Some((line("Id=")?.to_string(), restarts))
        })
        .collect()
}

/// The descriptions of units that are not loaded, from `systemctl show`, a
/// hundred at a time. What cannot be read is left out.
fn descriptions_of(read: &Ctx, systemctl: &str, units: &[String]) -> HashMap<String, String> {
    let mut found = HashMap::new();
    for chunk in units.chunks(100) {
        let mut argv: Vec<&str> = vec![
            systemctl,
            "show",
            "--property=Id",
            "--property=Description",
            "--no-pager",
            "--",
        ];
        argv.extend(chunk.iter().map(String::as_str));
        let Ok(out) = read.run(&argv) else {
            continue;
        };
        let (mut id, mut description) = (None, None);
        for line in out.stdout.lines().chain(std::iter::once("")) {
            if line.is_empty() {
                if let (Some(id), Some(description)) = (id.take(), description.take()) {
                    found.insert(id, description);
                }
                continue;
            }
            if let Some(name) = line.strip_prefix("Id=") {
                id = Some(name.to_string());
            } else if let Some(text) = line.strip_prefix("Description=") {
                description = Some(text.to_string());
            }
        }
    }
    found
}

/// The service that listens on TCP `port`, where that can be told: a socket
/// unit that listens there names the service it starts, and failing that the
/// process `ss` shows (a person sees only their own) names its unit through its
/// control group.
fn listener_unit(read: &Ctx, port: u16) -> Option<String> {
    let suffix = format!(":{port}");
    let systemctl = tool("systemctl");
    if let Ok(out) = read.run(&[
        systemctl.as_str(),
        "list-sockets",
        "--all",
        "--output=json",
        "--no-pager",
    ]) {
        if let Ok(Value::Array(sockets)) = serde_json::from_str::<Value>(out.stdout.trim()) {
            for socket in sockets {
                let listens = socket.get("listen").and_then(Value::as_str).unwrap_or("");
                if listens.ends_with(&suffix) {
                    if let Some(unit) = socket.get("activates").and_then(Value::as_str) {
                        return Some(unit.to_string());
                    }
                }
            }
        }
    }
    listener_group(read, port, |last| {
        last.ends_with(".service") && !last.contains("@.")
    })
}

/// The control group of the process that listens on `port`, by the last part of
/// its name, where that is one that `wanted` takes.
fn listener_group(read: &Ctx, port: u16, wanted: impl Fn(&str) -> bool) -> Option<String> {
    let filter = format!("sport = :{port}");
    let ss = tool("ss");
    let out = read
        .run(&[ss.as_str(), "-H", "-l", "-t", "-n", "-p", filter.as_str()])
        .ok()?;
    let pid: u32 = out
        .stdout
        .split("pid=")
        .nth(1)?
        .split(|character: char| !character.is_ascii_digit())
        .next()?
        .parse()
        .ok()?;
    let groups = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    groups
        .lines()
        .filter_map(|line| line.rsplit('/').next())
        .find(|last| wanted(last))
        .map(str::to_string)
}

// ------------------------------------------------------------------- logs.read

/// Said with every line that BusyBox's syslogd wrote. The journal knows itself
/// who sent a line; this log takes the sender's word for it.
const UNVERIFIED: &str = "The name before each line is what its sender called itself. This log does not check it: any account of this computer can write a line here under any name.";

/// Said when the lines of one service were asked for: OpenRC keeps what a
/// start script prints at start-up in a file of its own, which every account may read.
const AT_START_UP: &str = "What a service's start script printed while the computer started is in `/var/log/rc.log`: `tail -n 200 /var/log/rc.log` in a shell, without root.";

/// [`logs`] where OpenRC runs the system.
fn logs_on_openrc(read: &Ctx, query: &LogQuery) -> Result<Value, Failure> {
    if matches!(query.since.as_deref(), Some("previous"))
        || query.since.as_deref().is_some_and(|s| s.starts_with("start:-"))
    {
        return Err(bad_request(
            "AcornOS keeps no list of earlier starts, so `previous` and `start:-N` are not supported here. Give a time such as `-1h`, `yesterday` or `2026-12-15 10:00`.",
        ));
    }
    match crate::syslog::read(read, query) {
        Ok(found) => {
            let mut note = UNVERIFIED.to_string();
            if let Some(since) = found.only_since {
                note += &format!(
                    " Looking through the log took too long, so what is older than {} was left out. A later `time` helps.",
                    crate::grant::moment(since)
                );
            }
            if query.unit.is_some() {
                note = format!("{note} {AT_START_UP}");
            }
            value(LogsRead::Available {
                available: true,
                partial: found.only_since.is_some(),
                lines: found.lines,
                note: Some(note),
                read_to: None,
            })
        }
        Err(Ok(why)) => value(LogsRead::Missing {
            available: false,
            why,
        }),
        Err(Err(failure)) => Err(failure),
    }
}

fn logs(read: &Ctx, query: &LogQuery) -> Result<Value, Failure> {
    if host::init() == Init::Openrc {
        return logs_on_openrc(read, query);
    }
    // Older lines under a time filter other than a boot selector are read by time.
    let moment = match (&query.before, query.since.as_deref()) {
        (Some(cursor), Some(since))
            if since != "boot" && since != "previous" && !since.starts_with("start:-") =>
        {
            Some(cursor_moment(read, cursor)?)
        }
        _ => None,
    };
    let until = moment.map(|micros| format!("@{}.{:06}", micros / 1_000_000, micros % 1_000_000));
    let argv = log_command(query, until.as_deref());
    // Asked before the lines are read: an entry written in between is behind
    // it, so whoever goes on from there gets it.
    let end = match &query.before {
        None => last_entry(read),
        Some(_) => None,
    };
    let unavailable = |why: String| {
        value(LogsRead::Missing {
            available: false,
            why,
        })
    };
    let out = match read.try_words(&argv) {
        Ok(out) => out,
        // No journalctl on this system: that is an answer.
        Err(trouble @ Trouble::Missing(_)) => {
            return unavailable(trouble.into_failure().text);
        }
        Err(trouble) => return Err(trouble.into_failure()),
    };
    // journalctl ends with 1 and says nothing when `--grep` matched no line.
    let nothing_found = out.code == 1
        && out.signal.is_none()
        && out.stdout.trim().is_empty()
        && out.stderr.trim().is_empty();
    if !out.success() && !nothing_found {
        // No journal either is an answer; every other failure (a time that is
        // not one, a cursor that is not there, a timeout) is journalctl's.
        if out.stderr.contains("No journal files were found") {
            return unavailable(
                ops::tail(&out.stderr).unwrap_or_else(|| "There is no journal.".to_string()),
            );
        }
        return Err(ops::what_it_said(&out));
    }
    if out.stdout.trim().is_empty() && out.stderr.contains("No journal files were found") {
        return unavailable("There is no journal on this system.".to_string());
    }
    let mut lines = Vec::new();
    let mut moments: Vec<u64> = Vec::new();
    for line in out.stdout.lines() {
        let Ok(Value::Object(entry)) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let text = |name: &str| entry.get(name).and_then(Value::as_str).map(str::to_string);
        let Some(cursor) = text("__CURSOR") else {
            continue;
        };
        let micros: u64 = text("__REALTIME_TIMESTAMP")
            .and_then(|stamp| stamp.parse().ok())
            .unwrap_or(0);
        let priority: u8 = text("PRIORITY")
            .and_then(|level| level.parse().ok())
            .unwrap_or(6);
        let message = match entry.get("MESSAGE") {
            Some(Value::String(message)) => message.clone(),
            // Text with control characters or bad UTF-8 comes as bytes.
            Some(Value::Array(bytes)) => String::from_utf8_lossy(
                &bytes
                    .iter()
                    .filter_map(Value::as_u64)
                    .map(|byte| byte as u8)
                    .collect::<Vec<u8>>(),
            )
            .into_owned(),
            _ => String::new(),
        };
        moments.push(micros);
        lines.push(LogLine {
            cursor,
            at: micros / 1_000_000,
            priority,
            unit: text("_SYSTEMD_UNIT").or_else(|| text("SYSLOG_IDENTIFIER")),
            text: shortened(message),
        });
    }
    if let Some(before) = &query.before {
        // Newest first. Drop everything up to and including the entry the
        // cursor names (by time, newer entries of the same moment come before
        // it); if it is not there, drop what is not older than its moment.
        match lines.iter().position(|line| &line.cursor == before) {
            Some(at) => {
                lines.drain(..=at);
            }
            None => {
                if let Some(moment) = moment {
                    let mut keep = moments.iter().map(|each| *each < moment);
                    lines.retain(|_| keep.next().unwrap_or(false));
                }
            }
        }
    }
    let last_moment = match &query.after {
        Some(_) => moments.last().copied(),
        None => moments.first().copied(),
    };
    // All but the newer lines were read newest first.
    if query.after.is_none() {
        lines.truncate(PAGE);
        lines.reverse();
    }
    // A full page of newer lines may have more behind it, and the last line may
    // have been written after `end` was asked for: then it was read to there.
    let read_to = end.map(|(end, end_moment)| {
        let more = query.after.is_some() && lines.len() == PAGE;
        match lines.last().zip(last_moment) {
            Some((line, moment)) if more || moment >= end_moment => line.cursor.clone(),
            _ => end,
        }
    });
    // What a person sees may be less than root sees; journalctl says so.
    let partial = out
        .stderr
        .to_ascii_lowercase()
        .contains("not seeing messages from other users");
    value(LogsRead::Available {
        available: true,
        partial,
        lines,
        note: None,
        read_to,
    })
}

/// A line of the journal can be megabytes long; a page of two hundred of them
/// is not an answer. Longer than this, it is cut, with a sign.
const LINE_BYTES: usize = 32 * 1024;

pub(crate) fn shortened(mut text: String) -> String {
    if text.len() <= LINE_BYTES {
        return text;
    }
    let mut end = LINE_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push('…');
    text
}

// ------------------------------------------------------------------ disks.read

fn disks(read: &Ctx) -> Result<Value, Failure> {
    let lsblk = tool("lsblk");
    let (tree, why) = match read.run(&[lsblk.as_str(), "--json", "--bytes"]) {
        Ok(out) => (serde_json::from_str::<Value>(out.stdout.trim()).ok(), None),
        Err(problem) => (None, Some(plain(&problem, "lsblk"))),
    };
    let disks = tree
        .as_ref()
        .and_then(|value| value.get("blockdevices").cloned())
        .unwrap_or_else(|| Value::Array(Vec::new()));
    // `df` ends with 1 when one mount cannot be looked at; what it did list
    // still counts.
    // `-l` leaves network drives out before their size is asked: one whose
    // other end is gone would hold `df` until the limit.
    let df = tool("df");
    let (mut mounts, unsized_why) = match read.try_run(&[
        df.as_str(),
        "-l",
        "-B1",
        "--output=source,fstype,size,used,avail,target",
    ]) {
        Ok(out) => {
            let mounts = from_df(&out.stdout);
            let why = (mounts.is_empty() && !out.success())
                .then(|| ops::what_it_said(&out).text);
            (mounts, why)
        }
        Err(problem) => (Vec::new(), Some(plain(&problem.into_failure(), "df"))),
    };
    let why = unsized_why.or(why);
    if mounts.is_empty() {
        mounts = from_lsblk(&disks);
    }
    value(DisksRead { disks, mounts, why })
}

fn from_df(text: &str) -> Vec<Mount> {
    let mut mounts = Vec::new();
    for line in text.lines().skip(1) {
        let mut fields = line.split_whitespace();
        let (Some(source), Some(fs_type), Some(size), Some(used), Some(free)) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            continue;
        };
        let target = fields.collect::<Vec<_>>().join(" ");
        if target.is_empty() {
            continue;
        }
        mounts.push(Mount {
            source: source.to_string(),
            fs_type: fs_type.to_string(),
            target,
            size: size.parse().unwrap_or(0),
            used: used.parse().ok(),
            free: free.parse().ok(),
        });
    }
    mounts
}

/// What lsblk alone knows, when `df` could not say: the mount points (current
/// lsblk lists them as `mountpoints`, older as `mountpoint`) and the sizes,
/// without what is used and free.
fn from_lsblk(disks: &Value) -> Vec<Mount> {
    fn walk(node: &Value, mounts: &mut Vec<Mount>) {
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for child in children {
                walk(child, mounts);
            }
        }
        let mut targets: Vec<String> = node
            .get("mountpoints")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if let Some(single) = node.get("mountpoint").and_then(Value::as_str) {
            targets.push(single.to_string());
        }
        for target in targets {
            mounts.push(Mount {
                source: node
                    .get("path")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                fs_type: node
                    .get("fstype")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                target,
                size: node.get("size").and_then(Value::as_u64).unwrap_or(0),
                used: None,
                free: None,
            });
        }
    }
    let mut mounts = Vec::new();
    if let Value::Array(devices) = disks {
        for device in devices {
            walk(device, &mut mounts);
        }
    }
    mounts
}

// ---------------------------------------------------------------- network.read

pub(crate) fn network(read: &Ctx) -> Result<Value, Failure> {
    let ip = tool("ip");
    let mut links = Vec::new();
    let mut why = None;
    match read.run(&[ip.as_str(), "-j", "addr"]) {
        Ok(out) => {
            if let Ok(Value::Array(list)) = serde_json::from_str::<Value>(out.stdout.trim()) {
                for link in list {
                    let Some(name) = link.get("ifname").and_then(Value::as_str) else {
                        continue;
                    };
                    let mut addresses = Vec::new();
                    if let Some(found) = link.get("addr_info").and_then(Value::as_array) {
                        for address in found {
                            let Some(local) = address.get("local").and_then(Value::as_str) else {
                                continue;
                            };
                            match address.get("prefixlen").and_then(Value::as_u64) {
                                Some(prefix) => addresses.push(format!("{local}/{prefix}")),
                                None => addresses.push(local.to_string()),
                            }
                        }
                    }
                    let mac = link
                        .get("address")
                        .and_then(Value::as_str)
                        .filter(|mac| !mac.is_empty())
                        .map(str::to_string);
                    links.push(Link {
                        name: name.to_string(),
                        state: link
                            .get("operstate")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                        mac,
                        addresses,
                    });
                }
            }
        }
        Err(problem) => why = Some(plain(&problem, "ip")),
    }
    // The first default route's gateway.
    let default_route = read
        .run(&[ip.as_str(), "-j", "route"])
        .ok()
        .and_then(|out| serde_json::from_str::<Value>(out.stdout.trim()).ok())
        .and_then(|value| {
            value.as_array().and_then(|routes| {
                routes
                    .iter()
                    .find(|route| route.get("dst").and_then(Value::as_str) == Some("default"))
                    .cloned()
            })
        });
    let gateway = default_route
        .as_ref()
        .and_then(|route| route.get("gateway").and_then(Value::as_str))
        .map(str::to_string);
    value(NetworkRead {
        links,
        gateway,
        links_why: why,
    })
}

/// A failed program in recmcp's own words: what it said when it ended with an
/// exit status is its business, so only that it did not answer is told. What
/// stopped it before that (not there, no time) is already ours.
pub(crate) fn plain(problem: &Failure, program: &str) -> String {
    if problem.code.is_some() {
        format!("`{program}` ended with an error and gave no answer.")
    } else {
        problem.text.clone()
    }
}

// ------------------------------------------- release.check and release.known

/// One run of `recupdate check --json`. It prints its report also when the
/// channel was refused or not reached and it ends with that error, so a report
/// is the answer however it ended. With `release` (`release.known`, no
/// network): `installed` is the release this system was built from
/// (`release.json`, an empty object when there is none), `check` the report,
/// and `say` the sentences for a person.
#[derive(Debug)]
struct Updates {
    command: Vec<String>,
    release: Option<PathBuf>,
}

impl ops::Own for Updates {
    fn compose(&self, read: &Ctx) -> Result<Value, Failure> {
        let out = read
            .try_words(&self.command)
            .map_err(Trouble::into_failure)?;
        let check = match serde_json::from_str::<Value>(&out.stdout) {
            Ok(check @ Value::Object(_)) if check["schema"] == 1 => check,
            _ if out.success() => {
                return Err(
                    failed("recupdate gave no answer that can be read.").with_command(&self.command)
                )
            }
            _ => return Err(ops::what_it_said(&out)),
        };
        let Some(release) = &self.release else {
            return Ok(check);
        };
        let installed = read_object(release)?.unwrap_or_default();
        let say = crate::release::said(&check);
        Ok(serde_json::json!({"installed": installed, "check": check, "say": say}))
    }

    fn programs(&self) -> Vec<&str> {
        self.command
            .first()
            .map(String::as_str)
            .into_iter()
            .collect()
    }
}

fn updates(program: &Path, arguments: &[&str], release: Option<PathBuf>) -> Prepared {
    let mut command = vec![program.display().to_string()];
    command.extend(words(arguments));
    Prepared::Read(Read::own_within(Updates { command, release }, READ_LIMIT))
}

/// A release file's JSON object; `None` when the file is not there.
fn read_object(path: &Path) -> Result<Option<Map<String, Value>>, Failure> {
    let bytes = match ops::read_regular(path) {
        Ok(bytes) => bytes,
        Err(problem) => {
            if matches!(path.try_exists(), Ok(false)) {
                return Ok(None);
            }
            return Err(failed(format!(
                "The file {} cannot be read: {problem}.",
                path.display()
            )));
        }
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
        failed(format!(
            "The file {} is not JSON this console can read: {error}.",
            path.display()
        ))
    })?;
    ops::check_schema(&value, Schema::Plain(1), "says")
        .map_err(|problem| failed(format!("The file {} {problem}", path.display())))?;
    match value {
        Value::Object(map) => Ok(Some(map)),
        _ => unreachable!("check_schema accepts only objects"),
    }
}

// ---------------------------------------------------------------- the programs

/// The programs and facts the operations name. Outside `--dev` these are the
/// system's own; with it, the ``PROGRAM_*`` variables name others, for running
/// against the stand-ins.
#[derive(Debug, Clone)]
pub struct Programs {
    pub recab: PathBuf,
    pub recupdate: PathBuf,
    pub recboot: PathBuf,
    pub recfirewall: PathBuf,
    pub reboot: PathBuf,
    /// One root or two: `/usr/lib/recab/immutable` or
    /// `/var/lib/recab/installation.json` exists, as `releaseInstaller()`
    /// in `gui/kit/release.cpp` decides.
    pub ab: bool,
    /// The folder `recupdate` keeps `available.json` in.
    pub recupdate_state: PathBuf,
    /// The release file this system was built from.
    pub release_file: PathBuf,
}

impl Programs {
    /// The programs and facts, read in one place.
    pub fn read(context: &Context) -> Programs {
        let named = |variable: &str, default: PathBuf| -> PathBuf {
            context.named(variable).unwrap_or(default)
        };
        let ab = match (
            context.dev,
            context.named("AB").as_deref().and_then(Path::to_str),
        ) {
            (true, Some("1")) => true,
            (true, Some("0")) => false,
            _ => {
                std::path::Path::new("/usr/lib/recab/immutable").exists()
                    || std::path::Path::new("/var/lib/recab/installation.json").exists()
            }
        };
        Programs {
            recab: named("RECAB", PathBuf::from(tool("recab"))),
            recupdate: named("RECUPDATE", PathBuf::from(tool("recupdate"))),
            recboot: named("RECBOOT", PathBuf::from(tool("recboot"))),
            recfirewall: named("RECFIREWALL", PathBuf::from(tool("recfirewall"))),
            reboot: named("REBOOT", PathBuf::from(tool("reboot"))),
            ab,
            recupdate_state: named("RECUPDATE_STATE", PathBuf::from("/var/lib/recupdate")),
            release_file: named(
                "RELEASE_FILE",
                PathBuf::from("/usr/lib/levitate/release.json"),
            ),
        }
    }
}

// ------------------------------------------------- the system's own six answers

/// `system.about`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct About {
    pub host: String,
    pub os: Os,
    /// One root or two: two when `/usr/lib/recab/immutable` or
    /// `/var/lib/recab/installation.json` exists.
    pub roots: u8,
    pub kernel: String,
    /// Seconds since the machine started.
    pub uptime_secs: u64,
    pub load: [f64; 3],
    pub cpus: u32,
    pub memory: Memory,
    pub swap: Swap,
    /// Units that failed, by name.
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Os {
    pub id: String,
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    /// Bytes.
    pub total: u64,
    /// Bytes.
    pub available: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Swap {
    /// Bytes.
    pub total: u64,
    /// Bytes.
    pub free: u64,
}

/// `system.who`: every session in the machine's login records (utmp, or
/// elogind's files where OpenRC runs the system) that is still there, this person's own other sessions included. The
/// browser sign-ins of recweb are not in those records, so there is nothing of
/// the asking person's own present session to leave out.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhoElseList {
    /// Null when the records could not be read.
    pub others: Option<Vec<WhoElse>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WhoElse {
    pub user: String,
    /// The terminal, as `pts/1` or `tty1`; on OpenRC empty where the session
    /// has none.
    pub line: String,
    /// Where from: the host or address, else the terminal, else the program
    /// that signed the person in.
    pub from: String,
    /// Unix seconds.
    pub since: u64,
}

/// `services.list`: what systemd or OpenRC has, and what of it carries this page.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServicesList {
    Available {
        available: bool,
        services: Vec<Service>,
    },
    /// No systemd, or nothing could be read.
    Missing { available: bool, why: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Service {
    pub unit: String,
    pub description: String,
    pub active: String,
    pub sub: String,
    pub enabled: String,
    /// Stopping or disabling this unit takes this page away.
    pub carries_page: bool,
    /// How often systemd restarted it by itself, where it did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restarts: Option<u64>,
}

/// `logs.read`: oldest first.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum LogsRead {
    Available {
        available: bool,
        /// True when a person sees less than root sees.
        partial: bool,
        lines: Vec<LogLine>,
        /// What a reader has to know of these lines, where there is something.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        /// How far the journal was read, as a cursor: `after` it are the lines
        /// that are not in this answer yet, also where no line matched. Not
        /// said for older lines, nor where OpenRC runs the system.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        read_to: Option<String>,
    },
    /// No journal, or nothing could be read.
    Missing { available: bool, why: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogLine {
    pub cursor: String,
    /// Unix seconds.
    pub at: u64,
    /// 0 to 7, as journalctl numbers them.
    pub priority: u8,
    /// Who sent it: from the journal, which knows, or on OpenRC what the sender
    /// called itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    pub text: String,
}

/// `disks.read`: lsblk's tree, and the mounts of this computer's own disks and
/// memory; network drives are not listed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisksRead {
    /// lsblk's own `blockdevices` tree.
    pub disks: Value,
    pub mounts: Vec<Mount>,
    /// Why `df` could not say how full the mounts are, or else why `disks` is
    /// empty, when `lsblk` failed: the program's own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mount {
    pub source: String,
    #[serde(rename = "type")]
    pub fs_type: String,
    pub target: String,
    /// Bytes.
    pub size: u64,
    /// Bytes; left out, as `free` is, when `df` could not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<u64>,
    /// Bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free: Option<u64>,
}

/// `network.read`: addresses and the gateway. The firewall is `firewall.read`'s.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkRead {
    pub links: Vec<Link>,
    /// The default route's gateway; left out when there is none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway: Option<String>,
    /// Why `links` and `gateway` are empty, when `ip` failed: its own words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links_why: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Link {
    pub name: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mac: Option<String>,
    pub addresses: Vec<String>,
}
