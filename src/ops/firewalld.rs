//! The firewall where it is firewalld, on a system without recfirewall: goes
//! when no supported release has firewalld. Behind the feature `system`.

use crate::grant::Level;
use crate::helper::Row;
use crate::host::as_admin;
use crate::ops::system::{network as connections, plain, words};
use crate::ops::{
    bad_request, tool, wrong, Answer, Argument, Call, Ctx, Kind, Op, Own, Prepared, Read,
    Single, Who,
};
use crate::wire::{Failure, FailureKind};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::OnceLock;

/// Whether firewalld is the firewall here: there is no program `recfirewall`.
/// Looked at once. Root's helper looks for itself, and names no stand-in.
pub(crate) fn instead() -> bool {
    static THERE: OnceLock<bool> = OnceLock::new();
    !*THERE.get_or_init(|| match crate::recfirewall_stand_in() {
        Some(named) => named.is_file(),
        None => Path::new(&tool("recfirewall")).is_file(),
    })
}

/// Whether this unit or script is the firewall that a grant does not stop:
/// stopping it opens every port at once, where `network.port` opens one that
/// the person sees.
pub(crate) fn keeps(name: &str) -> bool {
    instead() && matches!(name, "firewalld" | "firewalld.service")
}

/// Whether the operation is one of this file.
pub(crate) fn changes(name: &str) -> bool {
    matches!(name, "network.port" | "network.service")
}

/// The rows of root's helper here.
pub(crate) const ROWS: &[Row] = &[
    (
        "network.read",
        Some(Level::Change),
        Some(Level::Change),
        &[],
    ),
    (
        "network.port",
        Some(Level::Change),
        Some(Level::Change),
        &["open", "zone", "port"],
    ),
    (
        "network.service",
        Some(Level::Change),
        Some(Level::Change),
        &["open", "zone", "name"],
    ),
];

/// The two changes. `network.read` is [`crate::ops::system`]'s, with the
/// firewall added here.
pub static OPS: &[Op] = &[
    Op {
        name: "network.port",
        arguments: &[
            Argument::new("open", Kind::Bool),
            Argument::new("zone", ZONE),
            Argument::new("port", PORT),
        ],
        who: Who::Root,
        answer: Answer::Json,
        changes: true,
        build,
    },
    Op {
        name: "network.service",
        arguments: &[
            Argument::new("open", Kind::Bool),
            Argument::new("zone", ZONE),
            Argument::new("name", SERVICE),
        ],
        who: Who::Root,
        answer: Answer::Json,
        changes: true,
        build,
    },
];

const ZONE: Kind = Kind::Other(zone);
const SERVICE: Kind = Kind::Other(service);
const PORT: Kind = Kind::Other(port_and_protocol);

fn build(call: &Call, _: &crate::ops::Context) -> Result<Prepared, Failure> {
    if !instead() {
        return Err(bad_request("The firewall here is recfirewall, and not firewalld."));
    }
    Ok(match call.name() {
        "network.port" => firewall_change(call, Port::Port),
        _ => firewall_change(call, Port::Service),
    })
}

/// The command a person types for one of these changes.
pub(crate) fn in_terminal(op: &str, args: &Value) -> String {
    let set = |name: &str| args.get(name).and_then(Value::as_bool) == Some(true);
    let text = |name: &str| args.get(name).and_then(Value::as_str).unwrap_or_default();
    let firewall = |what: &str, name: &str| {
        let change = format!(
            "firewall-cmd --zone={} --{}-{what}={name}",
            text("zone"),
            if set("open") { "add" } else { "remove" }
        );
        format!("{change} && {} --permanent", as_admin(&change))
    };
    match op {
        "network.port" => firewall("port", text("port")),
        _ => firewall("service", text("name")),
    }
}

/// `network.read` here: the connections, and what firewalld lets in.
#[derive(Debug)]
struct Network;

impl Own for Network {
    fn compose(&self, read: &Ctx) -> Result<Value, Failure> {
        let mut network = connections(read)?;
        let ip = tool("ip");
        // The interface the first default route leaves by.
        let out_by = read
            .run(&[ip.as_str(), "-j", "route"])
            .ok()
            .and_then(|out| serde_json::from_str::<Value>(out.stdout.trim()).ok())
            .and_then(|routes| {
                routes
                    .as_array()?
                    .iter()
                    .find(|route| route["dst"] == "default")?["dev"]
                    .as_str()
                    .map(str::to_string)
            });
        network["firewall"] = json!(firewall(read, out_by.as_deref()));
        Ok(network)
    }
}

pub(crate) fn read_network() -> Prepared {
    Prepared::Read(Read::own(Network))
}

/// The things `firewall-cmd` may open or close.
enum Port {
    Port,
    Service,
}

/// A firewall change, both at once and permanently: the permanent one is what
/// the next start has too.
fn firewall_change(call: &Call, what: Port) -> Prepared {
    let open = call.given("open").unwrap_or(true);
    let zone = call.text("zone").unwrap_or_default();
    let at_zone = format!("--zone={zone}");
    let change = match what {
        Port::Port => {
            let flag = if open { "--add-port" } else { "--remove-port" };
            format!("{flag}={}", call.text("port").unwrap_or_default())
        }
        Port::Service => {
            let flag = if open {
                "--add-service"
            } else {
                "--remove-service"
            };
            format!("{flag}={}", call.text("name").unwrap_or_default())
        }
    };
    let firewall_cmd = tool("firewall-cmd");
    Prepared::Read(Read::two(
        Single::Nothing,
        words(&[firewall_cmd.as_str(), at_zone.as_str(), change.as_str()]),
        words(&[
            firewall_cmd.as_str(),
            at_zone.as_str(),
            "--permanent",
            change.as_str(),
        ]),
    ))
}

fn zone(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| wrong(op, argument, "a zone"))?;
    if !simple_name(text, 64) {
        return Err(bad_request(format!("`{text}` is not a zone.")));
    }
    Ok(Value::String(text.into()))
}

fn service(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| wrong(op, argument, "a firewall service"))?;
    if !simple_name(text, 64) {
        return Err(bad_request(format!("`{text}` is not a service.")));
    }
    Ok(Value::String(text.into()))
}

fn port_and_protocol(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| wrong(op, argument, "a port and its protocol"))?;
    if !port(text) {
        return Err(bad_request(format!(
            "`{text}` is not a port and its protocol, as in `8443/tcp`."
        )));
    }
    Ok(Value::String(text.into()))
}

fn simple_name(text: &str, most: usize) -> bool {
    !text.is_empty()
        && text.len() <= most
        && !text.starts_with('-')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

/// A port with its protocol: `8443/tcp`.
fn port(text: &str) -> bool {
    let Some((number, protocol)) = text.split_once('/') else {
        return false;
    };
    // Digits only: `parse` takes a sign as well.
    number.bytes().all(|byte| byte.is_ascii_digit())
        && number.parse::<u16>().is_ok_and(|number| number != 0)
        && matches!(protocol, "tcp" | "udp" | "sctp" | "dccp")
}

/// An active zone, with the interfaces `--get-active-zones` gave it.
struct ActiveZone {
    name: String,
    interfaces: Vec<String>,
}

/// `firewall-cmd --get-active-zones`: a line with the zone's name (and
/// `(default)` for the default zone), then indented `interfaces:` and
/// `sources:` lines.
fn active_zones(text: &str) -> Vec<ActiveZone> {
    let mut zones: Vec<ActiveZone> = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with(char::is_whitespace) {
            if let (Some(zone), Some(list)) =
                (zones.last_mut(), line.trim().strip_prefix("interfaces:"))
            {
                zone.interfaces
                    .extend(list.split_whitespace().map(str::to_string));
            }
        } else if let Some(name) = line.split_whitespace().next() {
            zones.push(ActiveZone {
                name: name.to_string(),
                interfaces: Vec::new(),
            });
        }
    }
    zones
}

/// What `firewall` says, as `why`, when the firewall runs and this account may
/// not read its rules (firewalld asks polkit).
pub(crate) const FIREWALL_UNREAD: &str =
    "The firewall runs, but its open ports cannot be read by this account at the moment.";

fn firewall_trouble(problem: &Failure) -> String {
    let said = problem.text.to_lowercase();
    if problem.kind == FailureKind::NeedsAdmin || said.contains("authorization failed") {
        FIREWALL_UNREAD.to_string()
    } else if said.contains("not running") {
        "The firewall is not running.".to_string()
    } else {
        plain(problem, "firewall-cmd")
    }
}

fn firewall(read: &Ctx, out_by: Option<&str>) -> Firewall {
    let firewall_cmd = tool("firewall-cmd");
    let unavailable = |why: String, zone: Option<String>| Firewall {
        available: false,
        why: Some(why),
        zone,
        open: None,
        zones: None,
    };
    let default_zone = match read.run(&[firewall_cmd.as_str(), "--get-default-zone"]) {
        Ok(out) => out.stdout.trim().to_string(),
        Err(problem) => return unavailable(firewall_trouble(&problem), None),
    };
    let mut active = match read.run(&[firewall_cmd.as_str(), "--get-active-zones"]) {
        Ok(out) => active_zones(&out.stdout),
        Err(problem) => return unavailable(firewall_trouble(&problem), Some(default_zone)),
    };
    if active.is_empty() {
        active.push(ActiveZone {
            name: default_zone.clone(),
            interfaces: Vec::new(),
        });
    }
    // The zone the default route's interface is in comes first, then the
    // default zone, then the rest as the firewall named them.
    let rank = |zone: &ActiveZone| -> u8 {
        if out_by.is_some_and(|dev| zone.interfaces.iter().any(|each| each == dev)) {
            0
        } else if zone.name == default_zone {
            1
        } else {
            2
        }
    };
    active.sort_by_key(rank);

    // What a zone lets in is behind polkit, and where polkit wants a password
    // for it, asking firewalld opens a window on the person's screen. So polkit
    // is asked first, which shows none. Root is never asked for a password, and
    // EmberOS has no polkit: there firewalld lets root read and nobody else.
    let pkcheck = tool("pkcheck");
    let pid = std::process::id().to_string();
    if crate::account::euid() != 0
        && read
            .run(&[
                pkcheck.as_str(),
                "--action-id",
                "org.fedoraproject.FirewallD1.config.info",
                "--process",
                pid.as_str(),
            ])
            .is_err()
    {
        return unavailable(FIREWALL_UNREAD.to_string(), Some(active[0].name.clone()));
    }

    let mut known_ports: HashMap<String, Vec<String>> = HashMap::new();
    let mut zones = Vec::new();
    for zone in &active {
        let at_zone = format!("--zone={}", zone.name);
        let listed = |what: &str| -> Result<Vec<String>, String> {
            match read.run(&[firewall_cmd.as_str(), at_zone.as_str(), what]) {
                Ok(out) => Ok(out.stdout.split_whitespace().map(str::to_string).collect()),
                // `firewall-cmd --list-…` is what needs administrator access
                // on a system that does not let everyone read the rules: say
                // so rather than show an empty firewall.
                Err(problem) => Err(firewall_trouble(&problem)),
            }
        };
        let names = match listed("--list-services") {
            Ok(names) => names,
            Err(why) => return unavailable(why, Some(active[0].name.clone())),
        };
        let ports = match listed("--list-ports") {
            Ok(ports) => ports,
            Err(why) => return unavailable(why, Some(active[0].name.clone())),
        };
        let mut open = Vec::new();
        for name in names {
            let ports_of = known_ports
                .entry(name.clone())
                .or_insert_with(|| {
                    let info = format!("--info-service={name}");
                    read.run(&[firewall_cmd.as_str(), info.as_str()])
                        .ok()
                        .map(|out| service_ports(&out.stdout))
                        .unwrap_or_default()
                })
                .clone();
            let carries_page = name == "recweb";
            open.push(Open {
                kind: OpenKind::Service,
                name,
                ports: ports_of,
                carries_page,
            });
        }
        for port in ports {
            let carries_page = false;
            open.push(Open {
                kind: OpenKind::Port,
                name: port.clone(),
                ports: vec![port],
                carries_page,
            });
        }
        zones.push(Zone {
            zone: zone.name.clone(),
            default: zone.name == default_zone,
            interfaces: zone.interfaces.clone(),
            open,
        });
    }
    Firewall {
        available: true,
        why: None,
        zone: Some(zones[0].zone.clone()),
        open: Some(zones[0].open.clone()),
        zones: Some(zones),
    }
}

/// The ports a firewalld service opens, from `--info-service`: its `ports:`
/// line, as `22/tcp 80/tcp`.
fn service_ports(info: &str) -> Vec<String> {
    info.lines()
        .find_map(|line| line.trim().strip_prefix("ports:"))
        .map(|ports| ports.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Firewall {
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// The zone the page is changed in: the active zone that has the default
    /// route's interface, else the default zone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    /// What that zone lets in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open: Option<Vec<Open>>,
    /// Every active zone, that one first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zones: Option<Vec<Zone>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Zone {
    pub zone: String,
    /// True for the firewall's default zone.
    pub default: bool,
    pub interfaces: Vec<String>,
    pub open: Vec<Open>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Open {
    pub kind: OpenKind,
    /// The service's name, or the port as written.
    pub name: String,
    /// The ports this opens, as `"22/tcp"`.
    pub ports: Vec<String>,
    /// Closing this takes this page away.
    pub carries_page: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenKind {
    Service,
    Port,
}
