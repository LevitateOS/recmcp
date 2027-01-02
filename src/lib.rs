//! recmcp, the library: the operations, runs and pages of the person's own
//! software, and the MCP server that offers them to an agent in a chat.
//!
//! Two kinds of program are built on it. `recmcp` (`main.rs`) runs in a
//! container. A program with more to offer hands its own operations and pages
//! over in a [`Surface`]; the library knows nothing about them.
//!
//! | Module | Holds |
//! | --- | --- |
//! | [`ops`] | a row of the table ([`ops::Op`]), its checks, how a read runs; the sets [`ops::recipe`] and [`ops::container`], and with the feature `system` [`ops::recab`] and [`ops::system`] (recab, releases, services, logs, disks, network) |
//! | [`wire`] | [`wire::Failure`], and the task, record and lines of a run |
//! | [`run`] | one change as a process of its own, and looking at runs |
//! | [`ask`] | the question, and [`ask::Allowed`], the only way to a change |
//! | [`tools`] | what the agent and the pages may call |
//! | [`mcp`] | the protocol, and [`mcp::serve`] |
//! | `tasks` | a run as a task of the protocol |
//! | `progress` | how far the run is that a call waits for |
//! | `skills` | the skills of `skills/`, the prompts made from them, and the icon |
//! | `events` | with the feature `system`: what a host is told without asking |
//! | [`web`] | the files of the pages |
//! | [`clean`] | strangers' text |
//! | [`account`] | whose rights this process has |
//! | `grant`, `helper` | with the feature `system`: what a person allowed the agent to change in the system, and the part that runs as root and holds it to that; `limits` is what it leaves to the person at every level |
//! | `host` | with the feature `system`: systemd or OpenRC, sudo or doas, and the commands a person types for them |
//! | `openrc`, `syslog`, `apart` | with the feature `system`: what OpenRC says of its services; the log that BusyBox keeps there; how the helper gets free of its caller where systemd does not do it |
//! | `disks` | which disks are nearly full; in a container, `recmcp events` |
//! | `rights` | what a command that root runs for a person needs |
//! | `messages`, `qr` | messages to the person away from the chat, and the code that sets them up on a phone |

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub mod account;
#[cfg(feature = "system")]
mod apart;
pub mod ask;
pub mod clean;
pub mod disks;
#[cfg(feature = "system")]
pub mod connect;
#[cfg(feature = "system")]
pub mod events;
#[cfg(feature = "system")]
pub mod grant;
#[cfg(feature = "system")]
pub mod helper;
pub mod host;
#[cfg(feature = "system")]
mod instructions;
#[cfg(feature = "system")]
mod limits;
pub mod mcp;
pub mod messages;
#[cfg(feature = "system")]
mod openrc;
pub mod ops;
mod progress;
mod qr;
pub mod release;
mod rights;
pub mod root_states;
pub mod run;
mod skills;
#[cfg(feature = "system")]
mod syslog;
mod tasks;
pub mod tools;
pub mod web;
pub mod wire;

/// What a program hands to the library.
#[derive(Debug, Clone, Copy)]
pub struct Surface {
    /// Its name, as the host shows it. In capitals it begins the variables
    /// that `--dev` reads, as `RECMCP_RECIPE`.
    pub program: &'static str,
    pub version: &'static str,
    /// Its sets of operations. A name that is in none of them is refused.
    pub sets: &'static [&'static [ops::Op]],
    /// Its own files for the pages, beside the library's ([`web`]).
    pub files: &'static [web::File],
    /// The store whose sources the catalog is read from; None is the
    /// account's own, which is Recipe's default.
    pub store: Option<&'static str>,
}

/// Where this program is, as it was when it started: after an update the
/// kernel names the replaced file, which nothing can start any more.
static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// The program to start for a run.
pub fn program() -> &'static Path {
    PROGRAM.get().expect("main sets it first")
}

/// The first thing a `main` does: see where this program is.
pub fn remember_program() -> anyhow::Result<()> {
    let _ = PROGRAM.set(find_program()?);
    Ok(())
}

/// The port on this computer that the agent's connection came in by, over SSH,
/// as it was when this program started: later its environment is gone.
#[cfg(feature = "system")]
static CONNECTION: OnceLock<Option<u16>> = OnceLock::new();

/// What `main` does before it serves: see where the agent is.
#[cfg(feature = "system")]
pub fn remember_connection() {
    // The address and port there, and then those here.
    let port = std::env::var("SSH_CONNECTION")
        .ok()
        .and_then(|said| said.split_whitespace().nth(3)?.parse().ok());
    let _ = CONNECTION.set(port);
}

/// A stand-in for recagent, which `rules` calls: `RECAGENT_BIN` with `--dev`.
/// Kept like the connection, since the environment is gone later.
#[cfg(feature = "system")]
static RECAGENT: OnceLock<Option<PathBuf>> = OnceLock::new();

/// A stand-in for recfirewall: `RECMCP_RECFIREWALL` with `--dev`.
#[cfg(feature = "system")]
static RECFIREWALL: OnceLock<Option<PathBuf>> = OnceLock::new();

/// A stand-in for reclogin-page: `RECLOGIN_PAGE_BIN` with `--dev`.
#[cfg(feature = "system")]
static RECLOGIN_PAGE: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Optional brand directory override for `reclogin-page` with `--dev`.
#[cfg(feature = "system")]
static RECLOGIN_BRAND_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Optional directory override for KDE Plasma 6 binaries with `--dev`.
#[cfg(feature = "system")]
static KDE_BIN_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Desktop session environment variables remembered before `account::settle`
/// clears the inherited environment. Passed only to KDE user-scoped tools so
/// live D-Bus reloads, Wayland display queries, and XDG directories keep working.
#[cfg(feature = "system")]
static DESKTOP_ENV: OnceLock<Vec<(String, String)>> = OnceLock::new();

/// Variables preserved solely for KDE Plasma 6 user-scoped helpers.
#[cfg(feature = "system")]
const DESKTOP_VARS: &[&str] = &[
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_DATA_DIRS",
    "XDG_CACHE_HOME",
    "XDG_CURRENT_DESKTOP",
    "WAYLAND_DISPLAY",
    "DISPLAY",
];

/// What `main` does before `account::settle`: keep the session variables that
/// KDE Plasma 6 user tools need.
#[cfg(feature = "system")]
pub fn remember_desktop() {
    let vars = DESKTOP_VARS
        .iter()
        .filter_map(|name| {
            let val = std::env::var(name).ok()?;
            (!val.is_empty() && !val.chars().any(char::is_control))
                .then(|| ((*name).to_string(), val))
        })
        .collect();
    let _ = DESKTOP_ENV.set(vars);
}

#[cfg(feature = "system")]
pub(crate) fn desktop_env() -> &'static [(String, String)] {
    DESKTOP_ENV.get().map(Vec::as_slice).unwrap_or(&[])
}

/// What `main` does before it serves with `--dev`.
#[cfg(feature = "system")]
pub fn remember_stand_ins() {
    let named = |variable| {
        std::env::var_os(variable)
            .filter(|named| !named.is_empty())
            .map(PathBuf::from)
    };
    let _ = RECAGENT.set(named("RECAGENT_BIN"));
    let _ = RECFIREWALL.set(named("RECMCP_RECFIREWALL"));
    let _ = RECLOGIN_PAGE.set(named("RECLOGIN_PAGE_BIN"));
    let _ = RECLOGIN_BRAND_DIR.set(named("RECLOGIN_BRAND_DIR"));
    let _ = KDE_BIN_DIR.set(named("RECMCP_KDE_BIN_DIR"));
}

#[cfg(feature = "system")]
pub(crate) fn kde_bin_dir_stand_in() -> Option<&'static Path> {
    KDE_BIN_DIR.get().and_then(Option::as_deref)
}

#[cfg(feature = "system")]
pub(crate) fn reclogin_brand_dir() -> Option<&'static Path> {
    RECLOGIN_BRAND_DIR.get().and_then(Option::as_deref)
}

#[cfg(feature = "system")]
pub(crate) fn reclogin_page_stand_in() -> Option<&'static Path> {
    RECLOGIN_PAGE.get().and_then(Option::as_deref)
}

#[cfg(feature = "system")]
pub(crate) fn recfirewall_stand_in() -> Option<&'static Path> {
    RECFIREWALL.get().and_then(Option::as_deref)
}

#[cfg(feature = "system")]
pub(crate) fn recagent_stand_in() -> Option<&'static Path> {
    RECAGENT.get().and_then(Option::as_deref)
}

#[cfg(feature = "system")]
pub(crate) fn connection() -> Option<u16> {
    CONNECTION.get().copied().flatten()
}

fn find_program() -> anyhow::Result<PathBuf> {
    let path = std::env::current_exe()
        .map_err(|error| anyhow::anyhow!("could not find this program: {error}"))?;
    Ok(path
        .to_str()
        .and_then(|text| text.strip_suffix(" (deleted)"))
        .map(PathBuf::from)
        .unwrap_or(path))
}
