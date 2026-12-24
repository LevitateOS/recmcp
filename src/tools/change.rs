//! The tools of the level `change`: the root that starts next, when the spare
//! root is copied again, one setting
//! back to what the system ships, a service, the firewall, a restart. Behind the
//! feature `system`.
//!
//! Each of them asks the person, with what can be known about this one change,
//! and then has root's helper make it. In this order it is said what is wrong
//! with a call: the arguments; what no grant covers ([`limits`]); the grant that
//! is missing; that there is nothing to do; and only then the question.

use super::spare::Spare;
use super::system::{changes_in, listed, network, root_read, status};
use super::{
    account_name, args, bad, confirmed_name, confirmed_words, failed, go, op_named, plain_word,
    question, read, refused, reply, text_of, texts_of, word, Caller, Doc, Out, Plan, Stop,
};
use crate::ask::{in_terminal, ConfirmedBy, Question};
use crate::grant::{self, Roots};
use crate::ops::{self, recab::MOST_DAYS};
use crate::wire::Failure;
use crate::{helper, limits, mcp, run};
use serde_json::{json, Value};

/// One change that may be asked about: its operation and checked arguments. An
/// error names what is missing, as the grant.
fn may(caller: &Caller, name: &str, change: Value) -> Result<Plan, Stop> {
    let op = op_named(caller, name)?;
    let checked = ops::check(op, &change, caller.side.by())?;
    helper::may(op, &checked.args())?;
    Ok(Plan {
        op,
        args: checked.args(),
        question: None,
        approvals: Vec::new(),
        programs: Vec::new(),
        nothing: None,
        left_out: Vec::new(),
    })
}

/// Ask and do it. `told` is the question without its last line, the command.
/// The answer is the helper's, and who said yes.
fn ask_and_do(
    caller: &Caller,
    tool: &'static str,
    mut plan: Plan,
    told: String,
    yes: &str,
    no: &str,
) -> Result<(Value, ConfirmedBy), Stop> {
    let asked: Question = question(
        format!("{told}\nCommand: {}", in_terminal(plan.op.name, &plan.args)),
        yes,
        no,
    )?;
    plan.question = Some(asked);
    let done = go(caller, tool, &plan, None)?;
    match done.answer {
        Some(answer) => Ok((answer, done.confirmed)),
        None => Err(failed(
            "The change began a run and no answer. This is a fault in this program.",
        )),
    }
}

/// The answer of a change that is done.
fn done(lines: &[String], confirmed: ConfirmedBy, what: &str) -> Out {
    let mut doc = Doc::new();
    for line in lines {
        doc.line(line);
    }
    doc.line(confirmed_words(confirmed));
    reply(
        doc,
        json!({"done": what, "confirmed_by": confirmed_name(confirmed)}),
    )
}

/// There was nothing to do, so nobody was asked.
fn nothing(text: String) -> Out {
    let mut doc = Doc::new();
    doc.line(format!("{text} Nothing was changed, and nobody was asked."));
    reply(doc, json!({"done": "nothing", "confirmed_by": "nobody"}))
}

// ------------------------------------------------------------------ start_root

pub(super) fn start_root(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "start_root", &["what", "older"])?;
    let what = a.need("what")?.to_string();
    let older = a.flag("older")?;
    if older && what != "next" {
        return Err(bad("`older` goes with `what` `next`."));
    }
    let (name, change) = match what.as_str() {
        "next" if older => ("recab.boot-other", json!({"older": true})),
        "next" => ("recab.boot-other", json!({})),
        "cancel" => ("recab.boot-other", json!({"cancel": true})),
        "keep" => ("recab.keep", json!({})),
        _ => return Err(bad("`what` is `next`, `cancel` or `keep`.")),
    };
    let plan = may(caller, name, change)?;
    let s = status(caller, &grant::standing()).map_err(|why| {
        refused(format!("Nothing was changed: recab's state could not be read, so the person could not be told what starts. {why}"))
    })?;
    let plain = |key: &str| plain_word(&text_of(&s, key), 20);
    let (booted, other, default, once) = (
        plain("booted"),
        plain("other"),
        plain("boot_default"),
        plain("next_boot_once"),
    );
    let here = mcp::system();
    let spare = Spare::read(caller, &s);
    let holds = match (s["other_holds"].as_str(), spare.holds()) {
        (Some("copy"), Some(holds)) => {
            format!("It holds {holds}, with what was installed there since the copy.")
        }
        (_, Some(holds)) => format!("It holds {holds}."),
        _ => "recab does not say what it holds.".to_string(),
    };
    match what.as_str() {
        "next" => {
            if once == other {
                return nothing(format!("The next start already goes into root {other}, once. {holds} `restart` goes there now."));
            }
            if s["other_bootable"].as_bool() == Some(false)
                || s["other_healthy"].as_bool() == Some(false)
            {
                let mut text = format!("Nothing was changed: root {other} should not be started.");
                for problem in texts_of(&s, "other_problems").iter().take(5) {
                    text.push_str(&format!("\n- {}", word(problem, 200)));
                }
                text.push_str("\n`prepare_root` with `what` `copy` makes it a copy of the running system again.");
                return Err(refused(text));
            }
            let about = match spare.went_back() {
                Some(went_back) => format!(
                    "It holds {}.\n{} The same can happen again.",
                    spare.what(),
                    went_back.told
                ),
                None => holds,
            };
            // recab's own rule: with the running root as the default, a root
            // that lacks its changes starts only when that is said.
            let mut missing = Vec::new();
            if default == booted && matches!(text_of(&s, "relation").as_str(), "behind" | "both" | "unknown") {
                match root_read(caller, &grant::standing(), "recab.changes") {
                    Ok(answer) => missing = changes_in(&answer["changes"], &booted),
                    Err(why) if older => missing = vec![format!("which ones could not be read: {why}")],
                    // recab looks itself before it picks the root.
                    Err(_) => {}
                }
            }
            if !older && !missing.is_empty() {
                return Err(refused(format!(
                    "Nothing was changed: root {other} is older, it does not have these changes of root {booted}:\n{}`prepare_root` with `what` `copy` makes it the same as the running system, `what` `combine` does that and keeps what only root {other} has, and `older` true starts it as it is, if the person wants the older system.",
                    listed(&missing, 8)
                )));
            }
            let mut told = format!(
                "Start the spare root of {here} at the next start, once:\nRoot {other}. {about}\n"
            );
            if !missing.is_empty() {
                told.push_str(&format!("It is older: it does not have these changes of root {booted}, so they are not there while it runs:\n{}", listed(&missing, 8)));
            }
            if s["other_changed"].as_bool() == Some(true) {
                told.push_str("Somebody changed it by hand since recab or Recipe last wrote it.\n");
            }
            told.push_str(&format!("Nothing happens until the computer restarts. When that start goes badly, the one after it goes back to root {}. /etc and /home are the same in both.", if default.is_empty() { &booted } else { &default }));
            let (answer, confirmed) = ask_and_do(
                caller,
                "start_root",
                plan,
                told,
                "Start it next",
                "Leave it as it is",
            )?;
            let mut lines = vec![format!("The next start goes into root {other}, once. Nothing changes until the computer restarts: `restart` does that, or the person when it suits them.")];
            lines.extend(
                texts_of(&answer, "notes")
                    .iter()
                    .map(|note| format!("recab says: {}", word(note, 300))),
            );
            lines.push(
                "After it, read `system` again: it says which root runs and whether it is kept."
                    .to_string(),
            );
            done(&lines, confirmed, "next")
        }
        "cancel" => {
            if once.is_empty() {
                return nothing(format!("No root is picked for the next start alone. It goes into root {default}, the boot default."));
            }
            let told = format!("Take back which root of {here} starts next:\nThe next start goes into root {once}, once. After this it goes into root {default}, the boot default. What is in root {once} stays.");
            let (_, confirmed) = ask_and_do(
                caller,
                "start_root",
                plan,
                told,
                "Take it back",
                "Leave it as it is",
            )?;
            done(
                &[format!("The next start goes into root {default} again.")],
                confirmed,
                "cancel",
            )
        }
        _ => {
            if default == booted {
                return nothing(format!(
                    "Root {booted} is running, and it is the boot default already."
                ));
            }
            let mut told = format!("Keep the running root of {here}:\nRoot {booted} becomes the one that every start goes into. Now that is root {default}.\n");
            let failures = texts_of(&s, "new_failures")
                .iter()
                .map(|name| plain_word(name, 60))
                .collect::<Vec<_>>()
                .join(", ");
            if !failures.is_empty() {
                told.push_str(&format!("recab did not keep it by itself, because this failed here and worked on root {default}: {failures}.\n"));
            }
            told.push_str(&format!(
                "Root {default} stays as it is, and is the spare one then."
            ));
            let (_, confirmed) = ask_and_do(
                caller,
                "start_root",
                plan,
                told,
                "Keep it",
                "Do not keep it",
            )?;
            done(
                &[format!("Root {booted} is the boot default now.")],
                confirmed,
                "keep",
            )
        }
    }
}

// ------------------------------------------------------------------ copy_when

pub(super) fn copy_when(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "copy_when", &["when", "days"])?;
    let days = match (a.need("when")?, &arguments["days"]) {
        ("before-change", Value::Null) => None,
        ("days", days) if days.is_u64() => days.as_u64(),
        ("before-change", _) => return Err(bad("`days` goes with `when` `days`.")),
        ("days", _) => return Err(bad(format!("`when` `days` needs `days`, a whole number from 1 to {MOST_DAYS}."))),
        _ => return Err(bad("`when` is `before-change` or `days`.")),
    };
    let change = match days {
        Some(days) => json!({"days": days}),
        None => json!({}),
    };
    let plan = may(caller, "recab.copy-when", change)?;
    let s = status(caller, &grant::standing()).map_err(|why| {
        refused(format!("Nothing was changed: recab's state could not be read, so the person could not be told what is set now. {why}"))
    })?;
    let words = |days: Option<u64>| match days {
        Some(days) => format!("{days} days after the spare root falls behind"),
        None => "right before the next change of a program".to_string(),
    };
    let now = s["copy_when"]["days"].as_u64();
    if now == days {
        return nothing(format!("It is set so already: the spare root is copied again {}.", words(days)));
    }
    let after = match days {
        Some(days) => format!("After the spare root has been behind for {days} days, recab copies the running system over it by itself, and the older system it held is gone. Until then Recipe pauses before a change of a program, because the older root lacks something."),
        None => "When the spare root is only behind, the next change of a program first copies the running system over it, and the older system it held is gone then.".to_string(),
    };
    let told = format!(
        "Set when {} copies the running system over the spare root:\n{}, instead of {}.\n{after}",
        mcp::system(),
        words(days),
        words(now)
    );
    let (_, confirmed) = ask_and_do(caller, "copy_when", plan, told, "Set it", "Leave it as it is")?;
    done(
        &[format!("The spare root is copied again {}.", words(days))],
        confirmed,
        "set",
    )
}

// --------------------------------------------------------------- undo_settings

pub(super) fn undo_settings(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "undo_settings", &["path"])?;
    let path = a.need("path")?.to_string();
    // With one root there is nothing that could be looked at; `may` says so.
    if grant::roots() == Ok(Roots::Two) {
        limits::setting(&path)?;
    }
    let plan = may(caller, "recab.settings-reset", json!({"path": path}))?;
    // In a question a file's name may not pass for a sentence.
    if plain_word(&path, 1024) != path || path.len() > 300 {
        return Err(refused(format!("Nothing was changed: the name of that file has characters, or a length, that a question could not show clearly. The person can do it in a terminal: `{}`.", in_terminal(plan.op.name, &plan.args))));
    }
    let told = format!(
        "Set one file in /etc of {} back to what the system ships:\n{path}\nWhat was changed in it on this computer is undone at the next start, in both roots. The changed file is not deleted: recab moves it to /var/lib/recab/etc/set-aside. Until then everything stays as it is.",
        mcp::system()
    );
    let (_, confirmed) = ask_and_do(
        caller,
        "undo_settings",
        plan,
        told,
        "Set it back",
        "Leave it as it is",
    )?;
    done(
        &[format!("{path} goes back to what the system ships at the next start. The changed file is then under /var/lib/recab/etc/set-aside. Until the restart nothing is different.")],
        confirmed,
        "undo",
    )
}

// --------------------------------------------------------------------- service

/// A service's name without systemd's suffix, which OpenRC does not have.
fn plain_name(unit: &str) -> &str {
    unit.strip_suffix(".service").unwrap_or(unit)
}

/// What stops when this service does, where everybody would want to know.
fn ends_with(unit: &str) -> Option<&'static str> {
    match plain_name(unit) {
        "sshd" | "ssh" | "dropbear" => {
            Some("Nobody can sign in over SSH any more. Connections that are open can end too.")
        }
        "NetworkManager" | "networking" | "wpa_supplicant" | "iwd" | "connman" | "dhcpcd" => {
            Some("The computer can lose its network, and everybody who is connected over it.")
        }
        "tailscaled" | "wg-quick" | "openvpn" => {
            Some("Everybody who is connected over it loses the connection.")
        }
        "display-manager" | "gdm" | "sddm" | "lightdm" | "greetd" | "plasmalogin" => {
            Some("The desktop session ends with it, and what is not saved there is lost.")
        }
        _ => None,
    }
}

pub(super) fn service(arguments: &Value, caller: &Caller) -> Out {
    let a = args(arguments, "service", &["action", "name"])?;
    let action = a.need("action")?.to_string();
    let name = a.need("name")?.to_string();
    let op = op_named(caller, "services.do")?;
    ops::check(
        op,
        &json!({"action": action, "unit": name}),
        caller.side.by(),
    )?;
    let unit = limits::service(&action, &name, crate::account::euid())?;
    let id = unit.unit;
    let plan = may(caller, "services.do", json!({"action": action, "unit": id}))?;
    let running = unit.active == "active";
    let at_start = match unit.enabled.as_str() {
        "enabled" => "It starts with the computer.",
        "disabled" => "It does not start with the computer.",
        "static" | "indirect" | "generated" | "alias" => {
            "It has no setting for starting with the computer: something else starts it."
        }
        _ => "",
    };
    match (action.as_str(), unit.enabled.as_str()) {
        ("start", _) if running => return nothing(format!("`{id}` is running already.")),
        ("stop", _) if unit.active == "inactive" => {
            return nothing(format!("`{id}` is not running."))
        }
        ("enable", "enabled") => {
            return nothing(format!("`{id}` starts with the computer already."))
        }
        ("disable", "disabled") => {
            return nothing(format!("`{id}` does not start with the computer."))
        }
        ("enable" | "disable", "static" | "indirect" | "generated" | "alias") => {
            return nothing(format!(
                "`{id}` cannot be enabled or disabled: something else starts it."
            ))
        }
        _ => {}
    }
    let (title, yes, no, after) = match action.as_str() {
        "start" => (
            "Start a service on",
            "Start it",
            "Do not start it",
            "It is started now. That does not change whether it starts with the computer.",
        ),
        "stop" => (
            "Stop a service on",
            "Stop it",
            "Do not stop it",
            "It stops now. That does not change whether it starts with the computer.",
        ),
        "restart" => (
            "Restart a service on",
            "Restart it",
            "Do not restart it",
            "It stops and starts again now.",
        ),
        "enable" => (
            "Let a service start with",
            "Enable it",
            "Do not enable it",
            "It starts with the computer from now on. It is not started now.",
        ),
        _ => (
            "Let a service no longer start with",
            "Disable it",
            "Do not disable it",
            "It no longer starts with the computer. It is not stopped now.",
        ),
    };
    let mut told = format!("{title} {}:\n{}", mcp::system(), plain_word(&id, 130));
    if !unit.description.is_empty() {
        // The words are the unit file's, which only root writes.
        told.push_str(&format!(" ({})", word(&unit.description, 160)));
    }
    told.push_str(&format!(
        "\nNow: {}. {at_start}\n{after}",
        plain_word(&unit.active, 30)
    ));
    if matches!(action.as_str(), "stop" | "restart" | "disable") {
        if let Some(words) = ends_with(&id) {
            told.push_str(&format!(
                "\n{}{words}",
                match action.as_str() {
                    "disable" => "After the next start: ",
                    "restart" => "For a moment: ",
                    _ => "",
                }
            ));
        }
        if crate::connection().is_some()
            && matches!(plain_name(&id), "sshd" | "ssh" | "NetworkManager")
        {
            told.push_str("\nThe agent that asks this is itself connected over SSH.");
        }
    } else if matches!(plain_name(&id), "sshd" | "ssh") {
        told.push_str("\nPeople with an account here can then sign in over the network.");
    }
    let (_, confirmed) = ask_and_do(caller, "service", plan, told, yes, no)?;
    let mut lines = vec![format!(
        "`{}` went well.",
        crate::host::service_command(&action, &id)
    )];
    lines.push(format!("`logs` with `service` `{id}` shows what it says."));
    done(&lines, confirmed, &action)
}

// -------------------------------------------------------------------- firewall

/// Whether `22/tcp`, or a range as `1000-2000/tcp`, has this port in it.
fn holds(entry: &str, port: u16, protocol: &str) -> bool {
    let Some((numbers, said)) = entry.split_once('/') else {
        return false;
    };
    let (from, to) = numbers.split_once('-').unwrap_or((numbers, numbers));
    said == protocol
        && from.parse::<u16>().is_ok_and(|from| from <= port)
        && to.parse::<u16>().is_ok_and(|to| port <= to)
}

pub(super) fn firewall(arguments: &Value, caller: &Caller) -> Out {
    let a = args(
        arguments,
        "firewall",
        &["action", "port", "service", "zone"],
    )?;
    let open = match a.need("action")? {
        "open" => true,
        "close" => false,
        _ => return Err(bad("`action` is `open` or `close`.")),
    };
    let (kind, name) = match (a.text("port")?, a.text("service")?) {
        (Some(port), None) => ("port", port.to_string()),
        (None, Some(service)) => ("service", service.to_string()),
        _ => return Err(bad("Name a `port`, as `8443/tcp`, or a `service` of the firewall, as `https`: one of the two.")),
    };
    let named = a.text("zone")?.map(str::to_string);
    let (op, key) = if kind == "port" {
        ("network.port", "port")
    } else {
        ("network.service", "name")
    };
    let change = |zone: &str| json!({"open": open, "zone": zone, key: name});
    // What is wrong with the names comes before what is missing, and both
    // before the firewall is asked anything.
    may(caller, op, change(named.as_deref().unwrap_or("public")))?;

    let firewall = network(caller, &grant::standing())?["firewall"].clone();
    let Some(zone) = named.or_else(|| firewall["zone"].as_str().map(str::to_string)) else {
        return Err(refused(format!(
            "Nothing was changed: the firewall did not say which zone the network is in: {} Name the `zone` to go on without that.",
            super::sentence(&text_of(&firewall, "why"), 300)
        )));
    };
    let plan = may(caller, op, change(&zone))?;
    // What this zone lets in now; None where this account may not see it.
    let now: Option<Vec<Value>> = firewall["zones"].as_array().and_then(|zones| {
        let zone = zones
            .iter()
            .find(|each| each["zone"].as_str() == Some(&zone))?;
        zone["open"].as_array().cloned()
    });
    let this = |entry: &&Value| {
        entry["kind"].as_str() == Some(kind) && entry["name"].as_str() == Some(name.as_str())
    };
    let entry = now.as_ref().and_then(|now| now.iter().find(this));
    let port = name
        .split_once('/')
        .and_then(|(port, protocol)| Some((port.parse::<u16>().ok()?, protocol)));
    if !open && now.is_some() && entry.is_none() {
        let through = now.iter().flatten().find(|entry| {
            port.is_some_and(|(port, protocol)| {
                texts_of(entry, "ports")
                    .iter()
                    .any(|each| holds(each, port, protocol))
            })
        });
        return match through {
            Some(entry) => Err(refused(format!(
                "Nothing was changed: zone {zone} lets {name} in through {} `{}`, so closing the port alone would close nothing. Close that instead.",
                if entry["kind"].as_str() == Some("service") { "the service" } else { "the ports" },
                word(&text_of(entry, "name"), 60)
            ))),
            None => nothing(format!("Zone {zone} does not let the {kind} `{name}` in.")),
        };
    }

    let mut told = format!(
        "{} {kind} of the firewall of {}:\n{name}, in zone {zone}\n",
        if open { "Open a" } else { "Close a" },
        mcp::system()
    );
    let ports = entry
        .map(|entry| texts_of(entry, "ports"))
        .unwrap_or_default();
    if !open && kind == "service" && !ports.is_empty() {
        told.push_str(&format!(
            "It is open now, with {}.\n",
            ports
                .iter()
                .map(|port| plain_word(port, 30))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if now.is_none() {
        told.push_str("What this zone lets in now could not be read.\n");
    }
    told.push_str(if open {
        "Whoever reaches this computer over a network in that zone can then reach what listens there. It holds at once and after a restart."
    } else {
        "Nobody can reach it over a network in that zone any more. It holds at once and after a restart."
    });
    let touches = |wanted: u16| match port {
        Some((port, protocol)) => protocol == "tcp" && port == wanted,
        None => ports.iter().any(|each| holds(each, wanted, "tcp")),
    };
    let mine = crate::connection();
    let ssh = touches(22) || name == "ssh" || mine.is_some_and(touches);
    if ssh && open {
        told.push_str("\nThis is the way in over SSH.");
    } else if ssh {
        told.push_str(
            "\nThis is the way in over SSH: nobody can sign in over the network after it.",
        );
        if mine.is_some() {
            told.push_str(" The agent that asks this is itself connected that way, and can lose its connection.");
        }
    }
    let (_, confirmed) = ask_and_do(
        caller,
        "firewall",
        plan,
        told,
        if open { "Open it" } else { "Close it" },
        if open {
            "Do not open it"
        } else {
            "Do not close it"
        },
    )
    .map_err(half_done)?;
    done(
        &[format!(
            "The {kind} `{name}` is {} in zone {zone}, now and after a restart.",
            if open { "open" } else { "closed" }
        )],
        confirmed,
        if open { "open" } else { "close" },
    )
}

// ------------------------------------------------------------------ put_recipe

/// Where Recipe has the system's own recipes, `local` for everyone.
const SYSTEM_RECIPES: &str = "/var/lib/recipe/recipes";

pub(super) fn put_recipe(arguments: &Value, caller: &Caller) -> Out {
    use sha2::{Digest, Sha256};
    let a = args(arguments, "put_recipe", &["file", "name"])?;
    let file = std::path::PathBuf::from(a.need("file")?);
    if !file.is_absolute() {
        return Err(bad(
            "`file` is a whole path, such as /home/you/recipes/prog.rhai.",
        ));
    }
    let shown = word(&file.display().to_string(), 200);
    let name = match a.text("name")? {
        Some(name) => name.to_string(),
        None => file
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".rhai"))
            .unwrap_or_default()
            .to_string(),
    };
    // Read with this account's rights, which are the agent's: root reads no
    // file for anybody here, it is given the text.
    let read_it = || -> Result<String, Stop> {
        let bytes = ops::read_regular(&file)
            .map_err(|why| bad(format!("{shown} cannot be read: {why}.")))?;
        String::from_utf8(bytes).map_err(|_| bad(format!("{shown} is no UTF-8 text.")))
    };
    let text = read_it()?;
    let plan = may(caller, "recipes.put", json!({"name": name, "text": text}))?;

    let there = std::path::Path::new(SYSTEM_RECIPES).join(format!("{name}.rhai"));
    let before = std::fs::read_to_string(&there).ok();
    if before.as_deref() == Some(text.as_str()) {
        return nothing(format!(
            "The recipe {name} in the system's own recipes is this one already."
        ));
    }

    // Recipe reads it as a recipe, as this account, before anybody is asked.
    let validated = std::process::Command::new(ops::tool("recipe"))
        .arg("validate")
        .arg(&file)
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| failed(format!("`recipe validate` could not start: {error}")))?;
    let said = String::from_utf8_lossy(&validated.stdout).to_string()
        + &String::from_utf8_lossy(&validated.stderr);
    if !validated.status.success() {
        return Err(refused(format!(
            "Nothing was changed: Recipe refuses {shown}: {}",
            super::sentence(&said, 600)
        )));
    }
    if read_it()? != text {
        return Err(refused(format!(
            "Nothing was changed: {shown} changed while Recipe read it. Ask again."
        )));
    }
    let effective = serde_json::from_slice::<Value>(&validated.stdout)
        .map(|value| value["authority"]["effective"].clone())
        .unwrap_or_default();
    let hosts: Vec<String> = effective["network"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|host| plain_word(host, 80))
        .collect();
    let digest: String = Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();

    let mut told = format!(
        "Put the recipe {name} into the system's own recipes of {}:\n{shown}, {} bytes, SHA-256 {digest}\n",
        mcp::system(),
        text.len()
    );
    told.push_str(
        &match (hosts.is_empty(), effective["network_max_bytes"].as_u64()) {
            (true, _) => "Its installation reaches no network.\n".to_string(),
            (false, Some(most)) => format!(
                "Its installation may reach {} and download up to {} MiB.\n",
                hosts.join(", "),
                most.div_ceil(1024 * 1024)
            ),
            (false, None) => format!("Its installation may reach {}.\n", hosts.join(", ")),
        },
    );
    if before.is_some() {
        told.push_str(&format!(
            "It replaces the recipe {name} that is there now.\n"
        ));
    }
    told.push_str(&format!(
        "After it, `install` with `for` `everyone` takes it as `local:{name}` and runs it as root, into the spare root where there are two."
    ));
    let (_, confirmed) = ask_and_do(
        caller,
        "put_recipe",
        plan,
        told,
        "Put it there",
        "Do not put it there",
    )?;
    done(
        &[format!(
            "The recipe {name} is in the system's own recipes, {SYSTEM_RECIPES}/{name}.rhai. `install` with `names` [\"local:{name}\"] and `for` `everyone` installs it."
        )],
        confirmed,
        "put",
    )
}

/// The change is made twice, for now and for the next starts. Where only the
/// second went wrong, the first holds.
fn half_done(stop: Stop) -> Stop {
    match stop {
        Stop::Failed(Failure { kind, text, command: Some(command), code }) if command.contains("--permanent") => Stop::Failed(Failure {
            kind,
            text: format!("{text}\nThe change holds now, and not after a restart of the firewall or the computer: only writing it down went wrong."),
            command: Some(command),
            code,
        }),
        other => other,
    }
}

// --------------------------------------------------------------------- restart

pub(super) fn restart(arguments: &Value, caller: &Caller) -> Out {
    args(arguments, "restart", &[])?;
    let plan = may(caller, "system.restart", json!({}))?;
    limits::restart()?;
    let mut told = format!("Restart the computer {}:\n", mcp::system());
    let mut people: Vec<String> = read(caller, "system.who", json!({}))?["others"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|each| {
            format!(
                "{} ({})",
                plain_word(&text_of(each, "user"), 40),
                plain_word(&text_of(each, "from"), 60)
            )
        })
        .collect();
    people.sort();
    people.dedup();
    told.push_str(&match people.len() {
        0 => "Nobody is on record as signed in. ".to_string(),
        more => format!(
            "Signed in now: {}{}. ",
            people[..more.min(8)].join(", "),
            if more > 8 { " and more" } else { "" }
        ),
    });
    told.push_str("Every program ends, and what is not saved is lost.\n");
    let going: Vec<String> = run::list()
        .iter()
        .filter(|run| run.running)
        .map(|run| format!("{} ({})", run.record.id, plain_word(&run.record.op, 40)))
        .collect();
    if !going.is_empty() {
        told.push_str(&format!(
            "These runs of {} are cut off: {}.\n",
            account_name(),
            going.join(", ")
        ));
    }
    if grant::roots() == Ok(Roots::Two) {
        told.push_str(&match status(caller, &grant::standing()) {
            Ok(s) => {
                let plain = |key: &str| plain_word(&text_of(&s, key), 20);
                let (booted, once, default) = (
                    plain("booted"),
                    plain("next_boot_once"),
                    plain("boot_default"),
                );
                let next = if once.is_empty() { &default } else { &once };
                let holds = Spare::read(caller, &s)
                    .holds()
                    .map(|holds| format!(", which holds {holds}"))
                    .unwrap_or_default();
                if *next == booted {
                    format!("It starts into root {booted} again, the one that runs now.\n")
                } else {
                    format!(
                        "It starts into root {next}{}{holds}.\n",
                        if once.is_empty() { "" } else { ", once" }
                    )
                }
            }
            Err(_) => "Which root it starts into could not be read.\n".to_string(),
        });
    }
    told.push_str("The agent that asks this can end with it. A disk that asks for a password at the start needs somebody at the computer.");
    let (answer, confirmed) = ask_and_do(
        caller,
        "restart",
        plan,
        told,
        "Restart now",
        "Do not restart",
    )?;
    done(
        &[
            format!("The computer restarts in {} seconds, and this connection can end with it.", answer["restarts_in_secs"].as_u64().unwrap_or(5)),
            "After it, read `system` again: it says what runs now and what failed. Do not call `restart` again.".to_string(),
        ],
        confirmed,
        "restart",
    )
}
