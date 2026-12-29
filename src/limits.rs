//! What the level `change` does not reach: the services, settings and moments
//! that root's helper leaves to the person, though the operation is in its
//! table. Behind the feature `system`.
//!
//! The level is for a system that has to be run: its services, its firewall,
//! its settings, a restart. It also takes recipes and recipe sources for the
//! system, and recipes run as root, so it is no wall against root's rights.
//! What is limited here is to be no further way to them, and no way around
//! what limits and records the level itself. So for each change there is one
//! question here: can somebody who sends any arguments they like, as often as
//! they like, get more from it than its name says?
//!
//! Both sides ask. The helper decides, as root and right before the change; the
//! server asks first, so that nobody is asked about what would be refused. What
//! the server may not see it leaves to the helper. Each refusal names the one
//! command with which the person can do it all the same.

use crate::account;
use crate::grant::{root_alone, roots, Roots};
use crate::helper::{roots_json, RECEIPT, STORE};
use crate::host::{self, as_admin, service_command, Init};
use crate::openrc::{self, Ties};
use crate::ops::firewalld;
use crate::ops::system::crashed_now;
use crate::ops::{self, bad_request, failed};
use crate::run;
use crate::wire::{Failure, FailureKind};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Display;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

fn refused(text: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Refused, text)
}

/// What the helper asks before a change that is not Recipe's or a fill of the
/// spare root: whether this one is left to the person.
pub(crate) fn check(op: &str, args: &Value, caller: u32) -> Result<(), Failure> {
    let text = |key: &str| args[key].as_str().unwrap_or_default();
    match op {
        "services.do" => service(text("action"), text("unit"), caller).map(|_| ()),
        "logs.change" => ops::journal::check_change_limits(args),
        "recab.settings-reset" => {
            setting(text("path"))?;
            nobody_writes().map(|_| ())
        }
        "system.restart" => restart(),
        // recab would wait for its lock, and the caller with it.
        "recab.boot-other" | "recab.keep" => nobody_writes().map(|_| ()),
        _ => Ok(()),
    }
}

// ------------------------------------------------------------------- services

/// A service, as the system manager has it.
pub(crate) struct Service {
    /// Its own name, whichever of its names was asked for.
    pub unit: String,
    pub description: String,
    pub active: String,
    pub enabled: String,
    /// It is to start, and OpenRC has it as started though its program is gone.
    /// `start` does nothing with it, and a restart starts it.
    pub crashed: bool,
}

/// Services nobody stops or starts under a grant, with what they are. Without
/// the first ones the grant is not held to, or nobody can see what was done;
/// the others give a way in, or end the system or a person's session.
///
/// A name that ends with `*` stands for all that begin so, and `*` alone
/// before a name for all that end so.
const KEPT: &[(&str, &str)] = &[
    (
        "systemd-*",
        "it is a part of the system manager, which holds recmcp to its grant, keeps the log and starts and ends the system",
    ),
    ("run-*", "it is one that a program started for itself, as recmcp's own helper is"),
    ("rec*", "it belongs to the programs that run this system: its roots, its updates, its sign-in and recmcp itself"),
    ("nftables*", "it throws away the rules of the firewall"),
    ("iptables*", "it throws away the rules of the firewall"),
    ("ip6tables*", "it throws away the rules of the firewall"),
    ("ebtables*", "it throws away the rules of the firewall"),
    ("ipset*", "it throws away the rules of the firewall"),
    ("ufw*", "it throws away the rules of the firewall"),
    // Not `dbus-*`: `dbus-org.bluez.service` is another name of a service that
    // answers there.
    ("dbus.*", "the system manager is reached through it"),
    ("dbus-broker*", "the system manager is reached through it"),
    ("dbus-daemon*", "the system manager is reached through it"),
    ("messagebus*", "the system manager is reached through it"),
    ("polkit*", "it decides who may change what"),
    ("sssd*", "it decides who is who"),
    ("nslcd*", "it decides who is who"),
    ("winbind*", "it decides who is who"),
    ("audit*", "it keeps the record of what is done on this system"),
    ("rsyslog*", "it keeps the log"),
    ("syslog*", "it keeps the log"),
    ("selinux*", "it decides what programs may do"),
    ("apparmor*", "it decides what programs may do"),
    ("debug-shell*", "it opens a shell of root's"),
    ("emergency*", "it ends the running system"),
    ("rescue*", "it ends the running system"),
    ("initrd*", "it ends the running system"),
    ("kexec*", "it ends the running system"),
    ("*-offline-update.service", "it changes software and restarts the system"),
    ("*-system-upgrade.service", "it changes software and restarts the system"),
    ("*getty.service", "it is the sign-in of a terminal"),
    ("user*", "it holds the sessions of the people signed in"),
];

fn kept(unit: &str) -> Option<&'static str> {
    KEPT.iter()
        .find(
            |(name, _)| match (name.strip_prefix('*'), name.strip_suffix('*')) {
                (Some(end), _) => unit.ends_with(end),
                (_, Some(start)) => unit.starts_with(start),
                _ => unit == *name,
            },
        )
        .map(|(_, why)| *why)
}

/// What systemd says of a unit, one property to a name; a property that comes
/// more than once, as each command of a service does, has a line for each.
struct Unit(BTreeMap<String, Vec<String>>);

impl Unit {
    fn one(&self, name: &str) -> &str {
        self.0
            .get(name)
            .and_then(|lines| lines.first())
            .map_or("", String::as_str)
    }

    fn lines(&self, name: &str) -> impl Iterator<Item = &str> {
        self.0.get(name).into_iter().flatten().map(String::as_str)
    }

    fn words(&self, names: &[&str]) -> Vec<String> {
        names
            .iter()
            .flat_map(|name| self.lines(name))
            .flat_map(str::split_whitespace)
            .map(str::to_string)
            .collect()
    }
}

const COMMANDS: &[&str] = &[
    "ExecCondition",
    "ExecStartPre",
    "ExecStart",
    "ExecStartPost",
    "ExecReload",
    "ExecStop",
    "ExecStopPost",
];
/// Units that stop when this one does, and that start when it does: at once,
/// when a socket or a timer that came with it calls them, or when it ends.
const GO_ALONG: &[&str] = &["RequiredBy", "RequisiteOf", "BoundBy", "ConsistsOf"];
const COME_ALONG: &[&str] = &[
    "Requires",
    "Wants",
    "BindsTo",
    "Upholds",
    "Triggers",
    "OnSuccess",
    "OnFailure",
];
/// Of those, the ones that start when a service stops.
const AT_THE_END: &[&str] = &["OnSuccess", "OnFailure"];

fn show(units: &[String]) -> Result<Vec<Unit>, Failure> {
    let mut properties = vec![
        "Id",
        "Names",
        "Description",
        "LoadState",
        "ActiveState",
        "UnitFileState",
        "Transient",
        "FragmentPath",
        "DropInPaths",
        "User",
        "Group",
        "SupplementaryGroups",
        "AmbientCapabilities",
        "Environment",
        "EnvironmentFiles",
        "WorkingDirectory",
        "RootDirectory",
        "RootImage",
        "Conflicts",
        "ConflictedBy",
    ];
    properties.extend(COMMANDS);
    properties.extend(GO_ALONG);
    properties.extend(COME_ALONG);
    let mut command = vec![
        ops::tool("systemctl"),
        "show".to_string(),
        "--no-pager".to_string(),
        format!("--property={}", properties.join(",")),
        "--".to_string(),
    ];
    command.extend(units.iter().cloned());
    let not = |why: &str| failed(format!("Nothing was changed: {why}")).with_command(&command);
    let out = Command::new(&command[0])
        .args(&command[1..])
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| not(&error.to_string()))?;
    if !out.status.success() {
        return Err(not(String::from_utf8_lossy(&out.stderr).trim()));
    }
    // An empty line stands between two units.
    Ok(String::from_utf8_lossy(&out.stdout)
        .split("\n\n")
        .filter(|block| !block.trim().is_empty())
        .map(|block| {
            let mut unit = BTreeMap::<String, Vec<String>>::new();
            for (name, value) in block.lines().filter_map(|line| line.split_once('=')) {
                unit.entry(name.to_string())
                    .or_default()
                    .push(value.to_string());
            }
            Unit(unit)
        })
        .collect())
}

/// The service, where a grant reaches it. `unit` may leave `.service` out.
///
/// Services only: a target, a socket or a mount starts and stops others that
/// its name does not say. And no instance of a template: what stands after the
/// `@` goes into the command line of root's process, so whoever chooses it
/// writes a part of that line. `caller` is the account that asks.
pub(crate) fn service(action: &str, unit: &str, caller: u32) -> Result<Service, Failure> {
    if host::init() == Init::Openrc {
        return service_on_openrc(action, unit);
    }
    let in_terminal = format!(
        "The person can do it in a terminal: `{}`.",
        as_admin(&service_command(action, unit))
    );
    let no = |why: String| refused(format!("Nothing was changed: {why}. {in_terminal}"));
    if unit.contains('@') {
        return Err(no(format!("`{unit}` is an instance of a template, and what stands after the `@` becomes a part of a command of root's")));
    }
    const KINDS: &[&str] = &[
        ".target",
        ".socket",
        ".timer",
        ".path",
        ".mount",
        ".automount",
        ".swap",
        ".slice",
        ".scope",
        ".device",
        ".snapshot",
    ];
    if KINDS.iter().any(|kind| unit.ends_with(kind)) {
        return Err(no(format!(
            "`{unit}` is not a service, and an agent's grant covers services only"
        )));
    }
    let name = if unit.ends_with(".service") {
        unit.to_string()
    } else {
        format!("{unit}.service")
    };
    let found = show(std::slice::from_ref(&name))?;
    let Some(found) = found.first() else {
        return Err(failed(format!(
            "Nothing was changed: systemd said nothing about `{name}`."
        )));
    };
    match found.one("LoadState") {
        "loaded" => {}
        "not-found" => {
            return Err(bad_request(format!(
                "There is no service `{name}` here. `system` with `part` `services` lists them."
            )))
        }
        "masked" => {
            return Err(refused(format!("Nothing was changed: somebody masked `{name}`, so that nothing starts it. The person can take that back in a terminal: `{}`.", as_admin(&format!("systemctl unmask {name}")))))
        }
        other => return Err(no(format!("systemd could not read `{name}` (it says `{other}`)"))),
    }

    // Under any of its names.
    let id = found.one("Id").to_string();
    for each in found.words(&["Id", "Names"]) {
        if each.contains('@') {
            return Err(no(format!(
                "`{name}` is `{each}`, an instance of a template"
            )));
        }
        if let Some(why) = kept(&each) {
            return Err(no(format!(
                "a grant does not reach `{each}`, because {why}"
            )));
        }
    }
    if found.one("Transient") == "yes" {
        return Err(no(format!(
            "`{id}` is one that a program started for itself, as recmcp's own helper is"
        )));
    }
    if matches!(action, "stop" | "disable") && firewalld::keeps(&id) {
        return Err(no(
            "without the firewall every port is open at once. `firewall` opens one of them"
                .to_string(),
        ));
    }
    not_the_callers(found, caller).map_err(no)?;
    if matches!(action, "start" | "restart" | "enable") {
        others(std::slice::from_ref(&id), COME_ALONG, action, caller).map_err(no)?;
    }
    if matches!(action, "stop" | "restart") {
        others(std::slice::from_ref(&id), GO_ALONG, action, caller).map_err(no)?;
    }
    if matches!(action, "enable" | "disable") {
        also(found, action, caller).map_err(no)?;
    }
    Ok(Service {
        unit: id,
        description: found.one("Description").to_string(),
        active: found.one("ActiveState").to_string(),
        enabled: found.one("UnitFileState").to_string(),
        crashed: false,
    })
}

/// That nothing a grant does not reach stops with these: what needs them goes
/// with them, and what cannot run beside them goes when they start. And that no service which starts or stops along
/// runs what the caller wrote: its commands run with it, also those for its end.
fn others(ids: &[String], along: &[&str], action: &str, caller: u32) -> Result<(), String> {
    const MOST: usize = 400;
    let starts = along == COME_ALONG;
    let asked = ids.join("`, `");
    let running = |unit: &Unit| {
        matches!(
            unit.one("ActiveState"),
            "active" | "activating" | "reloading"
        )
    };
    let kept = |unit: &str| {
        if firewalld::keeps(unit) {
            return Some("without it every port is open at once");
        }
        kept(unit)
    };
    let mut seen: BTreeSet<String> = ids.iter().cloned().collect();
    let mut against = BTreeSet::new();
    let mut at_the_end = BTreeSet::new();
    let mut next = seen.clone();
    while !next.is_empty() {
        let round: Vec<String> = std::mem::take(&mut next).into_iter().collect();
        for unit in show(&round).map_err(|failure| failure.text)? {
            let name = unit.one("Id").to_string();
            let is_service = name.ends_with(".service");
            if !ids.contains(&name) {
                // One that is as it would be stays so, with all that hangs on
                // it. `enable` is about the next start, when a service that
                // runs now starts again; a target brings the whole system then.
                let stays = running(&unit) == starts && !(action == "enable" && is_service);
                if stays || unit.one("LoadState") != "loaded" {
                    continue;
                }
                if let Some(why) = kept(&name).filter(|_| !starts) {
                    return Err(format!("`{name}` would stop with `{asked}`, and {why}"));
                }
                // What a grant does not reach is the system's own.
                if is_service && kept(&name).is_none() {
                    not_the_callers(&unit, caller)
                        .map_err(|why| format!("{why}. `{name}` goes along with `{asked}`"))?;
                }
            }
            if starts {
                let each = unit.words(&["Conflicts", "ConflictedBy"]);
                against.extend(each.into_iter().filter(|each| kept(each).is_some()));
            } else {
                at_the_end.extend(unit.words(AT_THE_END));
            }
            for other in unit.words(along) {
                if seen.insert(other.clone()) {
                    next.insert(other);
                }
            }
        }
        if seen.len() > MOST {
            return Err(format!(
                "more than {MOST} other units hang on `{asked}`, which is more than this looks through"
            ));
        }
    }
    // They start, whatever ended: they are asked about as if they were the ones
    // to start.
    if !at_the_end.is_empty() {
        let ends: Vec<String> = at_the_end.into_iter().collect();
        for unit in show(&ends).map_err(|failure| failure.text)? {
            let name = unit.one("Id");
            if unit.one("LoadState") == "loaded"
                && name.ends_with(".service")
                && kept(name).is_none()
            {
                not_the_callers(&unit, caller)
                    .map_err(|why| format!("{why}. `{name}` starts when `{asked}` ends"))?;
            }
        }
        others(&ends, COME_ALONG, "start", caller)?;
    }
    if against.is_empty() {
        return Ok(());
    }
    let against: Vec<String> = against.into_iter().collect();
    for unit in show(&against).map_err(|failure| failure.text)? {
        let name = unit.one("Id");
        if let Some(why) = kept(name).filter(|_| running(&unit)) {
            return Err(format!(
                "`{name}` would stop when `{asked}` starts, and {why}"
            ));
        }
    }
    Ok(())
}

/// `enable` and `disable` do the same to the units a unit file names in
/// `Also=`, which systemd tells nowhere else.
fn also(unit: &Unit, action: &str, caller: u32) -> Result<(), String> {
    let mut along = Vec::new();
    for path in unit.words(&["FragmentPath", "DropInPaths"]) {
        let text = ops::read_regular(Path::new(&path))
            .map_err(|why| format!("{path} cannot be read ({why})"))?;
        for line in String::from_utf8_lossy(&text).lines() {
            let Some(("Also", named)) =
                line.split_once('=').map(|(key, value)| (key.trim(), value))
            else {
                continue;
            };
            for each in named.split_whitespace() {
                if let Some(why) = kept(each) {
                    return Err(format!("`{each}` goes with it, and {why}"));
                }
                if firewalld::keeps(each) {
                    return Err(format!("`{each}` goes with it"));
                }
                if each.contains(['@', '%']) {
                    return Err(format!("`{each}` goes with it, an instance of a template"));
                }
                along.push(each.to_string());
            }
        }
    }
    if action != "enable" || along.is_empty() {
        return Ok(());
    }
    for unit in show(&along).map_err(|failure| failure.text)? {
        let name = unit.one("Id");
        if name.ends_with(".service") && unit.one("LoadState") == "loaded" {
            not_the_callers(&unit, caller)
                .map_err(|why| format!("{why}. `{name}` is enabled with it"))?;
        }
    }
    others(&along, COME_ALONG, action, caller)
}

/// That no person decides what a service runs but the one whose account it runs
/// as: its unit files, its programs, and the files its command lines name.
///
/// Somebody may have made a service for a script in their home. Their agent can
/// write there, and starting that service would run what it wrote as root, or
/// as another account with what that one may do. A service that runs as the
/// caller's own account, with no more than it has, gives it nothing.
fn not_the_callers(unit: &Unit, caller: u32) -> Result<(), String> {
    let id = unit.one("Id");
    runs_only_its_own(unit, caller).map_err(|(whose, why)| {
        format!("`{id}` runs with {whose} rights, and {why}. Whoever can write there would decide what it does")
    })
}

/// [`not_the_callers`], as whose rights it runs with and what speaks against it.
fn runs_only_its_own(unit: &Unit, caller: u32) -> Result<(), (String, String)> {
    let roots = |why: String| ("root's".to_string(), why);
    let mut files = unit.words(&["FragmentPath", "DropInPaths"]);
    files.retain(|path| !path.is_empty());
    if files.is_empty() {
        return Err(roots(
            "it has no unit file that could be looked at".to_string(),
        ));
    }
    for path in &files {
        root_alone(Path::new(path)).map_err(roots)?;
    }
    let commands: Vec<&str> = COMMANDS.iter().flat_map(|name| unit.lines(name)).collect();
    let runs_as = unit.one("User");
    // `+`, `!` and `!!` before a command run it with more than the account has.
    // `systemctl show` gives them only in another form, so they are looked for
    // where they were written.
    let more = files.iter().any(|path| {
        ops::read_regular(Path::new(path)).map_or(true, |text| {
            String::from_utf8_lossy(&text).lines().any(|line| {
                line.split_once('=').is_some_and(|(key, value)| {
                    key.trim().starts_with("Exec")
                        && value
                            .trim_start()
                            .chars()
                            .take_while(|first| "@-:+!|".contains(*first))
                            .any(|first| "+!".contains(first))
                })
            })
        })
    });
    let roots_rights = more || matches!(runs_as, "" | "root" | "0");
    // The account, where it is there: some are made when the service starts.
    let account = runs_as.parse().ok().or_else(|| {
        account::named(runs_as)
            .ok()
            .flatten()
            .map(|account| account.uid)
    });
    let group = unit.one("Group");
    let no_more = (group.is_empty() || group == runs_as)
        && unit.one("SupplementaryGroups").is_empty()
        && unit.one("AmbientCapabilities").is_empty();
    if !roots_rights && account == Some(caller) && no_more {
        return Ok(());
    }
    // Its own files are the account's to write. The caller's never are, also
    // where the service runs as the caller and with more than they have.
    let (whose, owner) = if roots_rights {
        ("root's".to_string(), None)
    } else if account == Some(caller) {
        (format!("more than `{runs_as}`'s"), None)
    } else {
        (format!("`{runs_as}`'s"), account)
    };
    let mut named = BTreeSet::new();
    for line in commands {
        // `{ path=/usr/bin/x ; argv[]=/usr/bin/x --y ; ignore_errors=no ; …`
        let line = line.split(" ; ignore_errors=").next().unwrap_or(line);
        named.extend(paths_in(line));
    }
    for name in [
        "Environment",
        "EnvironmentFiles",
        "WorkingDirectory",
        "RootDirectory",
        "RootImage",
    ] {
        for line in unit.lines(name) {
            named.extend(paths_in(line));
        }
    }
    named
        .iter()
        .try_for_each(|path| not_a_persons(path, owner))
        .map_err(|why| (whose, why))
}

/// What a path is made of, beside letters and digits.
const PART_OF_A_PATH: &str = "/._-+@%~";

/// The whole paths in a line, wherever they stand in a word.
fn paths_in(line: &str) -> Vec<PathBuf> {
    let part = |character: char| character.is_alphanumeric() || PART_OF_A_PATH.contains(character);
    let mut paths = Vec::new();
    let mut before = ' ';
    let mut rest = line;
    while let Some(first) = rest.chars().next() {
        if first == '/' && !part(before) {
            let end = rest
                .find(|character: char| !part(character))
                .unwrap_or(rest.len());
            paths.push(PathBuf::from(&rest[..end]));
            rest = &rest[end..];
            before = '/';
            continue;
        }
        before = first;
        rest = &rest[first.len_utf8()..];
    }
    paths
}

/// That no person decides what is at a path that a service uses: no part of
/// the way belongs to one, and nobody else than its owner can write there. An
/// account of the system's own may own it, as a service's data does, and
/// `owner`, whose service it is.
fn not_a_persons(path: &Path, owner: Option<u32>) -> Result<(), String> {
    // `/proc/self` and `/proc/thread-self` name the process itself, not this
    // checker: their entries are kernel views and belong to whoever the
    // service runs as. `/proc/self/root` is that process's own root, whose
    // remaining path is still checked.
    let mut path = path.to_path_buf();
    for root in ["/proc/self/root", "/proc/thread-self/root"] {
        if let Ok(rest) = path.strip_prefix(root) {
            path = Path::new("/").join(rest);
            break;
        }
    }
    if path.starts_with("/proc/self") || path.starts_with("/proc/thread-self") {
        return Ok(());
    }
    let mut at = PathBuf::from("/");
    let mut ahead: VecDeque<_> = path
        .components()
        .map(|part| part.as_os_str().to_owned())
        .collect();
    let mut links = 0;
    let mut shared = false;
    while let Some(part) = ahead.pop_front() {
        match Path::new(&part).components().next() {
            Some(Component::RootDir) => at = PathBuf::from("/"),
            Some(Component::ParentDir) => {
                at.pop();
                continue;
            }
            Some(Component::Normal(name)) => at.push(name),
            _ => continue,
        }
        let about = match fs::symlink_metadata(&at) {
            Ok(about) => about,
            // Nothing is there, and nobody else can make it, but in a folder
            // that is everybody's.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return if shared {
                    Err(format!(
                        "{} is not there, and anybody can make it",
                        at.display()
                    ))
                } else {
                    Ok(())
                }
            }
            // As an ordinary account: root's helper sees it.
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied && account::euid() != 0 =>
            {
                return Ok(())
            }
            Err(error) => return Err(format!("{} cannot be read ({error})", at.display())),
        };
        shared = written_by_a_person(&at, &about, owner)?;
        if about.is_symlink() {
            links += 1;
            if links > 40 {
                return Err(format!("{} leads through too many links", path.display()));
            }
            let target = fs::read_link(&at)
                .map_err(|error| format!("{} cannot be read ({error})", at.display()))?;
            at.pop();
            for part in target.components().rev() {
                ahead.push_front(part.as_os_str().to_owned());
            }
        }
    }
    Ok(())
}

/// An error where a person owns this or can write to it. Whether it is a folder
/// like /tmp, where everybody can make files and nobody can replace another's.
fn written_by_a_person(at: &Path, about: &Metadata, owner: Option<u32>) -> Result<bool, String> {
    // Between a person's accounts and these, systemd gives out numbers to
    // services for as long as they run.
    let uid = about.uid();
    if uid >= 1000 && !(61184..=65519).contains(&uid) && owner != Some(uid) {
        return Err(format!("{} belongs to a person", at.display()));
    }
    let kind = about.file_type();
    if about.is_symlink() || kind.is_char_device() || kind.is_socket() || about.mode() & 0o022 == 0
    {
        return Ok(false);
    }
    if about.is_dir() && about.mode() & 0o1000 != 0 {
        return Ok(true);
    }
    Err(format!("others than root can write to {}", at.display()))
}

// --------------------------------------------------------- services on OpenRC

/// The same as [`KEPT`] where OpenRC runs the system, for the names that
/// services have there. Those of [`KEPT`] count as well.
const KEPT_BY_OPENRC: &[(&str, &str)] = &[
    ("syslog", "it keeps the log"),
    ("klogd", "it keeps the kernel's part of the log"),
    ("dbus", "the programs of the system reach each other through it"),
    ("elogind", "it holds the sessions of the people signed in"),
    ("polkit", "it decides who may change what"),
    ("auditd", "it keeps the record of what is done on this system"),
    ("crond", "it starts the timed work of this system as root"),
    ("local", "it runs the scripts in /etc/local.d as root"),
    ("udev*", "it makes the devices of this computer"),
    ("user*", "it holds the services of the people signed in"),
    ("rec*", "it belongs to the programs that run this system: its roots, its updates, its sign-in and recmcp itself"),
];
/// The runlevels that make the system ready and that end it.
const KEPT_RUNLEVELS: [&str; 3] = ["sysinit", "boot", "shutdown"];

/// Why a grant does not reach a service of this name.
fn kept_on_openrc(name: &str, ties: Option<&Ties>) -> Option<String> {
    let own = |name: &str| {
        KEPT_BY_OPENRC
            .iter()
            .find(|(kept, _)| match kept.strip_suffix('*') {
                Some(start) => name.starts_with(start),
                None => name == *kept,
            })
            .map(|(_, why)| *why)
            .or_else(|| kept(&format!("{name}.service")))
    };
    if let Some(why) = own(name) {
        return Some(why.to_string());
    }
    let levels = openrc::runlevels(name);
    if let Some(level) = KEPT_RUNLEVELS.iter().find(|level| levels.contains(**level)) {
        return Some(format!(
            "it is in the runlevel `{level}`, which {}",
            if *level == "shutdown" {
                "ends the system"
            } else {
                "makes the system ready"
            }
        ));
    }
    // Every program that loads rules of its own says so in this way.
    let stands_in = ties.is_some_and(|ties| ties.provides(name).contains("firewall"));
    (stands_in && !firewalld::keeps(name)).then(|| "it throws away the rules of the firewall".to_string())
}

/// [`service`] where OpenRC runs the system.
///
/// A service there is a script, and nobody can tell for certain what a script
/// will run. So beside what [`service`] asks, each script that runs for this has
/// to be one that came with the system or that Recipe installed ([`ours`]).
fn service_on_openrc(action: &str, unit: &str) -> Result<Service, Failure> {
    let shown: String = unit.chars().filter(|c| !c.is_control()).take(128).collect();
    let Some(name) = openrc::name_of(unit) else {
        return Err(refused(format!("Nothing was changed: `{shown}` is no name of a service that a grant reaches. `system` with `part` `services` lists them.")));
    };
    // The tool `service` makes a restart of it, so it is held to what a
    // restart is.
    let crashed = action == "start" && crashed_now().is_ok_and(|names| names.contains(name));
    let action = if crashed { "restart" } else { action };
    let in_terminal = format!(
        "The person can do it in a terminal: `{}`.",
        as_admin(&service_command(action, name))
    );
    let no = |why: String| refused(format!("Nothing was changed: {why}. {in_terminal}"));
    let Some(script) = openrc::script(name) else {
        return Err(bad_request(format!(
            "There is no service `{name}` here. `system` with `part` `services` lists them."
        )));
    };
    let mut ties = Ties::read();
    if let Some(why) = kept_on_openrc(name, ties.as_ref()) {
        return Err(no(format!(
            "a grant does not reach `{name}`, because {why}"
        )));
    }
    if matches!(action, "stop" | "disable") && firewalld::keeps(name) {
        return Err(no(
            "without the firewall every port is open at once. `firewall` opens one of them"
                .to_string(),
        ));
    }
    let recorded = recorded().map_err(no)?;
    ours(name, &script, &recorded).map_err(no)?;

    let root = account::euid() == 0;
    let known = |ties: &Option<Ties>| ties.as_ref().is_some_and(|ties| ties.knows(name));
    if root && (openrc::ties_are_old() || !known(&ties)) {
        renew_ties(&recorded).map_err(|why| {
            refused(format!("Nothing was changed: OpenRC has yet to see which services need each other since a script or a setting changed. For that it runs a part of every script as root, and {why}. The person can have it done in a terminal, and then this can be asked again: `{}`.", as_admin("rc-update -u")))
        })?;
        ties = Ties::read();
        if !known(&ties) {
            return Err(no(format!("OpenRC does not say what `{name}` needs")));
        }
        if let Some(why) = kept_on_openrc(name, ties.as_ref()) {
            return Err(no(format!(
                "a grant does not reach `{name}`, because {why}"
            )));
        }
    }
    // Without them the server leaves it to the helper, which makes them anew.
    if let Some(ties) = ties {
        along_on_openrc(action, name, &ties, &recorded).map_err(no)?;
    }
    let (mut active, _) = openrc::state(name, &openrc::Failures::default());
    if crashed {
        active = "failed";
    }
    Ok(Service {
        unit: name.to_string(),
        description: openrc::description(name),
        active: active.to_string(),
        enabled: openrc::enabled(name).to_string(),
        crashed,
    })
}

/// [`others`] where OpenRC runs the system.
fn along_on_openrc(
    action: &str,
    name: &str,
    ties: &Ties,
    recorded: &Digests,
) -> Result<(), String> {
    let mut asked = BTreeSet::from([name.to_string()]);
    let look = |other: &str, does: &str| {
        let script = openrc::script(other)
            .ok_or_else(|| format!("`{other}` has no script that could be looked at"))?;
        ours(other, &script, recorded)
            .map_err(|why| format!("{why}. `{other}` {does} with `{name}`"))
    };
    if matches!(action, "stop" | "restart") {
        let ends = ties.go_along(&asked);
        for other in &ends {
            let kept = if firewalld::keeps(other) {
                Some("without it every port is open at once".to_string())
            } else {
                kept_on_openrc(other, Some(ties))
            };
            if let Some(why) = kept {
                return Err(format!("`{other}` would stop with `{name}`, and {why}"));
            }
            look(other, "stops")?;
        }
        // A restart starts all of them again.
        asked.extend(ends);
    }
    if matches!(action, "start" | "restart" | "enable") {
        for other in ties.come_along(&asked, action == "enable") {
            look(&other, "starts")?;
        }
    }
    Ok(())
}

/// Have OpenRC make its list of dependencies anew, as it would do by itself with
/// the change that was asked for. That reads every script there is, with its
/// settings, and runs the part of it that says what it needs. So none of them
/// may be one that a person has a say in. In a script that came with the system
/// or with Recipe, what it does when it starts plays no part in this.
fn renew_ties(recorded: &Digests) -> Result<(), String> {
    for name in openrc::names() {
        let Some(script) = openrc::script(&name) else {
            continue;
        };
        root_alone(&script)?;
        if known(&script, recorded)? == Some(true) {
            each_nobody_elses(&name, openrc::settings(&name))?;
        } else {
            nobody_elses(&name, &script)?;
        }
    }
    let program = ops::tool("rc-update");
    root_alone(Path::new(&program))?;
    let done = ops::Read::lasting(vec![program, "-u".to_string()], Duration::from_secs(20))
        .carry_out_unasked();
    done.map(|_| ()).map_err(|failure| {
        format!(
            "that went wrong: {}",
            failure.text.trim_end().trim_end_matches('.')
        )
    })
}

/// That a script is the one this system came with, or one that Recipe installed
/// for everyone, unchanged, and that no person has a say in what it does.
///
/// Where the system has one root there is no other copy of what it came with. A
/// script that is on no record of Recipe's then only has to be root's alone,
/// with no such path in it.
fn ours(name: &str, script: &Path, recorded: &Digests) -> Result<(), String> {
    if fs::symlink_metadata(script).map_or(true, |about| about.is_symlink()) {
        return Err(format!("`{name}` is an instance: its script {} is a link to another one, and its name becomes a part of what that does", script.display()));
    }
    nobody_elses(name, script)?;
    match known(script, recorded)? {
        Some(true) => Ok(()),
        None if roots()? == Roots::One => Ok(()),
        // The server may not see all that root's helper sees.
        _ if account::euid() != 0 && fs::read_dir(SHIPPED).is_err() && roots()? == Roots::Two => {
            Ok(())
        }
        _ => Err(format!("{} is not as this system came with it, and not as Recipe installed it. A service is a script, and nobody can tell for certain what one that was written or changed by hand will run", script.display())),
    }
}

/// Whether a script is as this system came with it, or as Recipe has it on
/// record. None where nothing says how it should be.
fn known(script: &Path, recorded: &Digests) -> Result<Option<bool>, String> {
    let text = ops::read_regular(script)
        .map_err(|why| format!("{} cannot be read ({why})", script.display()))?;
    let path = script.strip_prefix("/").unwrap_or(script);
    let shipped = match roots()? {
        Roots::Two => ops::read_regular(&Path::new(BOOTED).join(path)).ok(),
        Roots::One => None,
    };
    if shipped.as_ref() == Some(&text) {
        return Ok(Some(true));
    }
    Ok(match path.to_str().and_then(|path| recorded.get(path)) {
        Some(digest) => Some(*digest == sha256(&text)),
        None => shipped.map(|_| false),
    })
}

/// That a service's script and its settings are root's alone, and name nothing
/// that a person can write.
fn nobody_elses(name: &str, script: &Path) -> Result<(), String> {
    let mut files = openrc::settings(name);
    files.push(script.to_path_buf());
    each_nobody_elses(name, files)
}

fn each_nobody_elses(name: &str, files: Vec<PathBuf>) -> Result<(), String> {
    let homes = homes();
    for file in files {
        root_alone(&file)?;
        let text = match fs::File::open(&file) {
            // As an ordinary account: root's helper reads it.
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied && account::euid() != 0 =>
            {
                continue
            }
            _ => ops::read_regular(&file)
                .map_err(|why| format!("{} cannot be read ({why})", file.display()))?,
        };
        // With the service's own name in place of the variable for it, without
        // comments, and with the lines whole that go on in the next one.
        let whole = openrc::with_name(&String::from_utf8_lossy(&text), name)
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n")
            .replace("\\\n", "");
        whole
            .lines()
            .try_for_each(|line| {
                names_no_persons(line, &homes)?;
                // As the shell puts it together: `"/"home` is `/home`.
                names_no_persons(&line.replace(['"', '\'', '\\'], ""), &homes)
            })
            .map_err(|why| format!("`{name}` runs with root's rights, and {} names a place where a person can decide what it does: {why}", file.display()))?;
    }
    Ok(())
}

/// Folders whose folders are people's: what stands in them is a person's, also
/// when none of them is there yet.
const PEOPLES: &[&str] = &["/home", "/run/user", "/media", "/run/media"];

/// Those, and the homes of this system's people.
fn homes() -> Vec<PathBuf> {
    let accounts = fs::read_to_string("/etc/passwd").unwrap_or_default();
    let mut homes: Vec<PathBuf> = PEOPLES.iter().map(PathBuf::from).collect();
    homes.extend(accounts.lines().filter_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        let uid: u32 = fields.get(2)?.parse().ok()?;
        let home = Path::new(fields.get(5)?);
        (uid >= 1000 && !(61184..=65535).contains(&uid) && home.components().count() > 1)
            .then(|| home.to_path_buf())
    }));
    homes
}

/// That a line of a script names no place of a person's.
///
/// A script puts its words together when it runs. So a path does not end where
/// a variable, a pattern or another quote goes on with it: then everything that
/// it could become counts. `~` is a home, whoever's it is.
fn names_no_persons(line: &str, homes: &[PathBuf]) -> Result<(), String> {
    let part = |c: char| c.is_alphanumeric() || PART_OF_A_PATH.contains(c);
    // Wherever it stands: in `-C/home/x` or `$root/home/x` as well.
    for home in homes.iter().filter_map(|home| home.to_str()) {
        let found = line.match_indices(home).any(|(at, _)| {
            !line[at + home.len()..].starts_with(|c: char| c.is_alphanumeric() || "_-.".contains(c))
        });
        if found {
            return Err(format!("{home} is people's"));
        }
    }
    for (at, _) in line.match_indices('~') {
        let before = line[..at].chars().next_back();
        let after = line[at + 1..].chars().next();
        if !before.is_some_and(|c| c.is_alphanumeric() || "!~".contains(c))
            && after.is_some_and(|c| c.is_alphanumeric() || "/_".contains(c))
        {
            return Err("`~` is somebody's home".to_string());
        }
    }
    let mut from = 0;
    while let Some(at) = line[from..].find('/').map(|at| from + at) {
        let end = line[at..]
            .find(|c: char| !part(c))
            .map_or(line.len(), |end| at + end);
        from = end;
        let mut before = line[..at].chars().rev();
        let starts = match before.next() {
            Some(c) if part(c) => {
                // An option with its value, as `-f/tmp/x`.
                c.is_alphanumeric()
                    && before.next() == Some('-')
                    && !before.next().is_some_and(part)
            }
            _ => true,
        };
        if !starts {
            continue;
        }
        let path = Path::new(&line[at..end]);
        not_a_persons(path, None)?;
        let mut after = line[end..].chars();
        let goes_on = |c: Option<char>| c.is_some_and(|c| "$`{*?[\\".contains(c));
        let next = after.next();
        let quote = |c: Option<char>| matches!(c, Some('"' | '\''));
        let after_quote = after.next();
        if goes_on(next)
            || (quote(next)
                && (goes_on(after_quote) || quote(after_quote) || after_quote.is_some_and(part)))
        {
            any_below(&line[at..end])?;
        }
    }
    Ok(())
}

/// That nothing whose path begins so is a person's, or can become one's.
fn any_below(start: &str) -> Result<(), String> {
    let (folder, begins) = start.rsplit_once('/').unwrap_or(("", start));
    // `/` alone in front of a variable says nothing: it may stand in a pattern.
    if folder.is_empty() && begins.is_empty() {
        return Ok(());
    }
    let folder = PathBuf::from(format!("{folder}/"));
    // Something that is not there yet: an error where anybody could make it.
    not_a_persons(&folder.join(".recmcp"), None)?;
    let Ok(entries) = fs::read_dir(&folder) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(begins) {
            continue;
        }
        let path = entry.path();
        if PEOPLES
            .iter()
            .any(|home| Path::new(home).starts_with(&path))
            && !begins.is_empty()
        {
            return Err(format!("{start}… can become {}", path.display()));
        }
        // A terminal's device is whoever's is signed in there, and no file.
        let about = fs::symlink_metadata(&path).ok();
        let file = |about: &Metadata| about.is_file() || about.is_dir() || about.is_symlink();
        if let Some(about) = about.filter(file) {
            let shared = written_by_a_person(&path, &about, None).map_err(|why| {
                format!("{start}… can become one that a person has a say in: {why}")
            })?;
            if shared && !begins.is_empty() {
                return Err(format!(
                    "{start}… can become {}, where anybody can make files",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

/// The digests of services' scripts, by their path without the first `/`.
type Digests = BTreeMap<String, String>;

/// The digests that Recipe has on record for the scripts of services it
/// installed for everyone, or that the system's release brought.
fn recorded() -> Result<Digests, String> {
    #[derive(Deserialize)]
    struct Receipt {
        schema_version: u32,
        packages: BTreeMap<String, Package>,
    }
    #[derive(Deserialize)]
    struct Package {
        files: Vec<Vec<Value>>,
    }
    let receipt: Option<Receipt> = roots_json(&Path::new("/").join(RECEIPT))?;
    let Some(receipt) = receipt else {
        return Ok(Digests::new());
    };
    let odd = || format!("/{RECEIPT} is not what this recmcp knows");
    if receipt.schema_version != 2 {
        return Err(odd());
    }
    let mut found = Digests::new();
    for package in receipt.packages.values() {
        // [how much of the path before it stays, the rest, kind and mode, …]:
        // a file's digest is next, a hard link's comes after its target.
        let mut path = String::new();
        for record in &package.files {
            let (Some(shared), Some(rest), Some(kind)) = (
                record.first().and_then(Value::as_u64),
                record.get(1).and_then(Value::as_str),
                record.get(2).and_then(Value::as_str),
            ) else {
                return Err(odd());
            };
            let shared = shared as usize;
            if !path.is_char_boundary(shared) {
                return Err(odd());
            }
            path.truncate(shared);
            path.push_str(rest);
            if !path.contains("/init.d/") {
                continue;
            }
            let at = match kind.chars().next() {
                Some('f') => 3,
                Some('h') => 4,
                // A folder, or a link, which no script may be.
                _ => continue,
            };
            if let Some(digest) = record.get(at).and_then(Value::as_str) {
                found.insert(path.clone(), digest.to_string());
            }
        }
    }
    Ok(found)
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

// ------------------------------------------------------------------- settings

/// What in `/etc` a grant may set back: how this computer looks and sounds, its
/// language, keyboard and time, and how a terminal's programs behave.
///
/// These and no others. Of any other file it would have to be known that it
/// does not decide who gets in, who may do what, what root runs, whom this
/// system trusts or who can reach it, because what the system ships can be
/// looser than what a person made of it: the shipped `reclogin.conf` can let a
/// guest in again. Nobody can know that of the files of software that is
/// installed later, and of the 2000 that ship most are of that kind somewhere:
/// each service that listens, the folders of scripts for the network and the
/// sign-in, and `xdg`, with the lock of the screen and what starts in a session.
///
/// A path below `/etc`, with all that is under it; the last part may end with
/// `*`, for all that begin so.
const OPEN: &[&str] = &[
    // Time, language, keyboard. Each chrony.conf that ships takes the time from
    // a pool and lets nobody ask.
    "adjtime",
    "chrony.conf",
    "chrony/chrony.conf",
    "conf.d/loadkeys",
    "locale.conf",
    "localtime",
    "timezone",
    "vconsole.conf",
    "X11/xorg.conf.d/00-keyboard.conf",
    "xdg/kcminputrc",
    "xdg/kxkbrc",
    // Its name and what it says of itself.
    "hostname",
    "machine-info",
    "issue",
    "motd",
    "motd.d",
    // Looks, letters and sound.
    "alsa",
    "asound.conf",
    "fonts",
    "gtk-3.0",
    "gtk-4.0",
    "openal",
    "paperspecs",
    "papersize",
    // The terminal's programs.
    "DIR_COLORS*",
    "GREP_COLORS",
    "groff",
    "inputrc",
    "man_db.conf",
    "mke2fs.conf",
    "nanorc",
    "vimrc",
    "virc",
    // The battery, scanners, and which program opens a file.
    "UPower",
    "sane.d/airscan.conf",
    "sane.d/dll.conf",
    "sane.d/epsonds.conf",
    "xdg/mimeapps.list",
    "xdg/user-dirs.conf",
    "xdg/user-dirs.defaults",
];

/// Whether [`OPEN`] has the path with these parts.
fn open(parts: &[&str]) -> bool {
    OPEN.iter().any(|path| {
        let mut parts = parts.iter();
        path.split('/').all(|name| {
            parts
                .next()
                .is_some_and(|part| match name.strip_suffix('*') {
                    Some(start) => part.starts_with(start),
                    None => *part == name,
                })
        })
    })
}

/// Where recab keeps `/etc`: what the running root ships, and what this
/// computer made of it.
const SHIPPED: &str = "/run/recab/booted/etc";
/// The running root as it ships, with nothing of this computer's in it.
const BOOTED: &str = "/run/recab/booted";
const CHANGED: &str = "/var/lib/recab/etc/upper";

/// Whether one setting may go back to what the system ships, under a grant: a
/// file that everybody may read, by its whole path in `/etc`. recab writes the
/// wish down, and the start after this moves the changed file aside.
pub(crate) fn setting(path: &str) -> Result<(), Failure> {
    let shown: String = path.chars().filter(|c| !c.is_control()).take(200).collect();
    let no = |why: String| {
        refused(format!(
            "Nothing was changed: {why}. The person can do it in a terminal: `{}`.",
            as_admin(&format!("recab settings reset {shown}"))
        ))
    };
    // As it is written: no `..`, no `//`, nothing that another program reads
    // as another path.
    let parts: Vec<&str> = match path.strip_prefix("/etc/") {
        Some(rest)
            if path.len() <= 1024
                && !path.chars().any(char::is_control)
                && rest.split('/').all(|part| !matches!(part, "" | "." | "..")) =>
        {
            rest.split('/').collect()
        }
        _ => {
            return Err(bad_request(
                "`path` is the whole path of one file in /etc, as /etc/hostname.",
            ))
        }
    };
    if !open(&parts) {
        return Err(no(format!("a grant sets back the looks, language, keyboard, sound and time of this system, and not {shown}. Such a file can decide who gets in, what root runs or who reaches this computer, and what the system ships there can be looser than what was made of it")));
    }

    let root = account::euid() == 0;
    // What is there at the end of the way, where everybody may read it and no
    // part of the way is a link. None where there is nothing.
    let look = |base: &str| -> Result<Option<Metadata>, Failure> {
        let mut at = PathBuf::from(base);
        for (index, part) in parts.iter().enumerate() {
            at.push(part);
            let about = match fs::symlink_metadata(&at) {
                Ok(about) => about,
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ) =>
                {
                    return Ok(None)
                }
                Err(error) => {
                    return Err(failed(format!(
                        "Nothing was changed: {} cannot be read ({error}).",
                        at.display()
                    )))
                }
            };
            let last = index + 1 == parts.len();
            let kind = about.file_type();
            // recab's mark for a file that was deleted on this computer.
            if kind.is_char_device() && about.rdev() == 0 {
                if last {
                    return Ok(Some(about));
                }
                return Err(no(
                    "the folder it is in was deleted on this computer".to_string()
                ));
            }
            if kind.is_symlink() && !last {
                return Err(no(format!(
                    "the way to it leads through a link, {}",
                    at.display()
                )));
            }
            let everybody = if about.is_dir() { 0o005 } else { 0o004 };
            if !kind.is_symlink() && about.mode() & everybody != everybody {
                return Err(no(format!(
                    "{} is kept from other accounts, so what is in it is the person's to undo",
                    at.display()
                )));
            }
            if last {
                if about.is_dir() {
                    return Err(no(
                        "that is a folder, and a grant covers one file at a time".to_string(),
                    ));
                }
                return Ok(Some(about));
            }
        }
        Ok(None)
    };
    // The same file as everybody sees it: the server can say this much.
    look("/etc")?;
    if !Path::new(SHIPPED).is_dir() {
        return if root {
            Err(no(format!(
                "{SHIPPED} is not there, so it cannot be seen what the system ships"
            )))
        } else {
            Ok(())
        };
    }
    match look(SHIPPED)? {
        Some(about) if !about.file_type().is_char_device() => {}
        _ => {
            return Err(no(
                "the system ships no such file, so going back would delete it".to_string(),
            ))
        }
    }
    match look(CHANGED) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(refused(format!(
            "Nothing was changed: {shown} is as the system ships it, so there is nothing to undo."
        ))),
        Err(_) if !root => Ok(()),
        Err(failure) => Err(failure),
    }
}

// -------------------------------------------------------------------- restart

/// How long a system runs before an agent may restart it: a program that did so
/// at every sign-in would leave the person no moment to take the grant back.
const SETTLED: u64 = 120;

/// Whether the computer may restart now: nothing that root writes is halfway.
pub(crate) fn restart() -> Result<(), Failure> {
    let up = fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|text| text.split('.').next()?.parse::<u64>().ok())
        .unwrap_or(SETTLED);
    if up < SETTLED {
        return Err(refused(format!("Nothing was changed: this system started {up} seconds ago, and an agent may restart it after {SETTLED}. Ask again in {} seconds.", SETTLED - up)));
    }
    let going = run::list()
        .into_iter()
        .find(|run| run.running && Path::new(run::ROOT_RUNS).join(&run.record.id).is_dir());
    if let Some(run) = going {
        return Err(refused(format!(
            "Nothing was changed: run {} ({}) writes to this system and has not ended. Follow it with `run_status`, and then ask again.",
            run.record.id, run.record.title
        )));
    }
    Ok(())
}

/// The lock of recab and Recipe.
const LOCK: &str = "/run/lock/recab.lock";

/// [`LOCK`], while nobody writes to the other root. None where there is no such
/// lock: on a system with one root, or where neither has run since the start.
pub(crate) fn nobody_writes() -> Result<Option<File>, Failure> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(LOCK)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(failed(format!(
                "Nothing was changed: {LOCK} cannot be opened ({error})."
            )))
        }
    };
    hold(file).map(Some)
}

/// The same lock, made where it is not there yet: the first `recab copy` since
/// the start would make it, and find nobody who holds it. Only for a system
/// with two roots, and only root can.
///
/// Nothing is written into it: what stands there names who holds it, for the
/// recab or Recipe that waits.
fn nobody_begins() -> Result<File, Failure> {
    let not = |why: &dyn Display| failed(format!("Nothing was changed: {LOCK}: {why}."));
    let open = |new: bool| {
        OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(new)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(LOCK)
    };
    let file = match open(true) {
        // Only root may open it, whatever was asked of this process: who can
        // open it can hold it.
        Ok(file) => file
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map(|()| file),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => open(false),
        Err(error) => Err(error),
    }
    .map_err(|error| not(&error))?;
    let about = file.metadata().map_err(|error| not(&error))?;
    if !about.is_file() || about.uid() != 0 {
        return Err(not(&"it is no ordinary file of root's"));
    }
    hold(file)
}

/// recab's lock, when nobody else holds it.
fn hold(file: File) -> Result<File, Failure> {
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(file);
    }
    Err(refused("Nothing was changed: recab or Recipe is writing to the other root, started in a terminal or by the system. Ask again when it has ended."))
}

/// Recipe's own lock, which each change of the system's software holds, also one
/// that a person started in a terminal and also with one root, where recab's is
/// not taken. It is opened as Recipe opens it, and made where it is not there
/// yet: a file that is made later would be no hold on who makes it.
///
/// Whoever wants both takes recab's first, as Recipe does.
fn recipe_rests() -> Result<File, Failure> {
    let folder = Path::new(STORE).join("system-producer");
    let lock = folder.join("change.lock");
    let not =
        |why: &dyn Display| failed(format!("Nothing was changed: {}: {why}.", lock.display()));
    // No link of somebody else's on the way, and nobody else who can put one
    // there between this and the next line.
    root_alone(&lock).map_err(|why| not(&why))?;
    for folder in [Path::new(STORE), &folder] {
        match fs::create_dir(folder) {
            // Everybody may look, whatever was asked of this process.
            Ok(()) => fs::set_permissions(folder, fs::Permissions::from_mode(0o755))
                .map_err(|error| not(&error))?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(not(&error)),
        }
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&lock)
        .map_err(|error| not(&error))?;
    if !file.metadata().is_ok_and(|about| about.is_file()) {
        return Err(not(&"it is no ordinary file"));
    }
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(file);
    }
    Err(refused("Nothing was changed: Recipe is changing the software of this system, started in a terminal or by the system. Ask again when it has ended."))
}

/// recupdate's lock, which `recupdate apply` holds to its end: its last part,
/// which puts the new kernel in place, holds neither of the two others. Made
/// where it is not there yet, private to root as recupdate makes it.
fn recupdate_rests() -> Result<File, Failure> {
    const LOCK: &str = "/run/lock/recupdate-apply.lock";
    let not = |why: &dyn Display| failed(format!("Nothing was changed: {LOCK}: {why}."));
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(LOCK)
        .map_err(|error| not(&error))?;
    if !file.metadata().is_ok_and(|about| about.is_file()) {
        return Err(not(&"it is no ordinary file"));
    }
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .map_err(|error| not(&error))?;
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(file);
    }
    Err(refused("Nothing was changed: `recupdate apply` is installing a release. Ask again when it has ended."))
}

/// All three locks, so that from here to the restart nobody begins to write to
/// either root.
pub(crate) fn all_rests() -> Result<(Option<File>, File, File), Failure> {
    let recupdate = recupdate_rests()?;
    let recab = match roots() {
        Ok(Roots::One) => nobody_writes()?,
        _ => Some(nobody_begins()?),
    };
    Ok((recab, recipe_rests()?, recupdate))
}

/// How long the answer has to reach the person before the restart.
pub(crate) const BEFORE_RESTART: Duration = Duration::from_secs(5);
