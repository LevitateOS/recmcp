//! The tool `firewall`, on a system without recfirewall: goes when no
//! supported release has firewalld. Behind the feature `system`.

use super::change::{ask_and_do, done, may, nothing};
use super::{
    args, bad, changed, obj, plain_word, read, refused, text_of, text_schema, texts_of, word,
    Caller, Out, Side, Stop, Tool,
};
use crate::grant::{self, Level, Standing};
use crate::wire::Failure;
use crate::{helper, mcp};
use serde_json::{json, Value};

pub(super) const TOOL: Tool = Tool {
    name: "firewall",
    title: "Open or close a port",
    description: "Opens or closes one port, or one service the firewall knows by name, now and after a restart. `system` with `part` `network` says what is open. The person is asked first. It needs the level `change` (`sudo recmcp allow change`). With two roots the settings in /etc are saved before the first such change; `sudo recab settings restore NAME` brings them back (`sudo recab status` lists the names).",
    side: Side::Agent,
    visible_to: &[Side::Agent],
    shows: false,
    read_only: false,
    destructive: true,
    idempotent: true,
    open_world: false,
    input: || {
        obj(
            json!({
                "action": {"type": "string", "enum": ["open", "close"]},
                "port": text_schema("The port and its protocol, as `8443/tcp`. This or `service`."),
                "service": text_schema("A service of the firewall, as `https`. This or `port`."),
                "zone": text_schema("The zone of the firewall. Without it: the one this computer's network is in.")
            }),
            &["action"],
        )
    },
    output: changed,
    run: firewall,
};

/// The network and the firewall. Where the firewall does not tell this account
/// what it lets in and the grant covers the firewall, root's helper reads it.
pub(super) fn network(caller: &Caller, standing: &Standing) -> Result<Value, Stop> {
    let own = read(caller, "network.read", json!({}))?;
    if own["firewall"]["available"].as_bool() == Some(false) && standing.level >= Level::Change {
        return Ok(helper::read("network.read").unwrap_or(own));
    }
    Ok(own)
}

/// The firewall's lines for `system`, from what [`network`] read.
pub(super) fn told(network: &Value, standing: &Standing, lines: &mut Vec<String>) {
    let text = |value: &Value, key: &str| value[key].as_str().unwrap_or_default().to_string();
    let firewall = &network["firewall"];
    if firewall["available"].as_bool() == Some(true) {
        let open: Vec<String> = firewall["open"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|entry| format!("{} ({})", word(&text(entry, "name"), 40), texts_of(entry, "ports").join(" ")))
            .collect();
        lines.push(format!(
            "Firewall, zone {}: lets in {}.",
            word(&text(firewall, "zone"), 40),
            if open.is_empty() { "nothing".to_string() } else { open.join(", ") }
        ));
    } else {
        let why = text(firewall, "why");
        lines.push(if why == crate::ops::firewalld::FIREWALL_UNREAD {
            format!(
                "Firewall: {why} {}",
                if standing.level >= Level::Change {
                    "Root's helper could not read them either.".to_string()
                } else {
                    grant::naming_this("With the level `change` (`sudo recmcp allow change`) root's helper reads them for this account; so does an active session at this computer.")
                }
            )
        } else {
            format!("Firewall: {}", super::sentence(&why, 200))
        });
    }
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

