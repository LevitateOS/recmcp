//! What the level `change` does not reach: the services, settings and moments
//! that root's helper leaves to the person, though the operation is in its
//! table. Behind the feature `system`.
//!
//! The level is for a system that has to be run: its services, its firewall,
//! its settings, a restart. It is no way to root's rights, and no way around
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
use crate::helper::STORE;
use crate::ops::{self, bad_request, failed};
use crate::run;
use crate::wire::{Failure, FailureKind};
use serde_json::Value;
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
        "recab.settings-reset" => {
            setting(text("path"))?;
            nobody_writes().map(|_| ())
        }
        "system.restart" => restart(),
        // recab would wait for its lock, and the caller with it.
        "recab.boot-other" | "recab.keep" | "recab.copy-when" => nobody_writes().map(|_| ()),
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

/// The firewall may be started. Stopping it opens every port at once, where
/// `network.port` opens one that the person sees.
const FIREWALL: &str = "firewalld.service";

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
    let in_terminal =
        format!("The person can do it in a terminal: `sudo systemctl {action} {unit}`.");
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
            return Err(refused(format!("Nothing was changed: somebody masked `{name}`, so that nothing starts it. The person can take that back in a terminal: `sudo systemctl unmask {name}`.")))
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
    let ends = matches!(action, "stop" | "disable");
    if ends && id == FIREWALL {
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
    })
}

/// That nothing a grant does not reach stops with these: what needs them goes
/// with them, and what cannot run beside them goes when they start, as
/// firewalld does for nftables. And that no service which starts or stops along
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
        if unit == FIREWALL {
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
                if each == FIREWALL {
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

/// The whole paths in a line, wherever they stand in a word.
fn paths_in(line: &str) -> Vec<PathBuf> {
    const PART: &str = "/._-+@%~";
    let part = |character: char| character.is_alphanumeric() || PART.contains(character);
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
const CHANGED: &str = "/var/lib/recab/etc/upper";

/// Whether one setting may go back to what the system ships, under a grant: a
/// file that everybody may read, by its whole path in `/etc`. recab writes the
/// wish down, and the start after this moves the changed file aside.
pub(crate) fn setting(path: &str) -> Result<(), Failure> {
    let shown: String = path.chars().filter(|c| !c.is_control()).take(200).collect();
    let no = |why: String| {
        refused(format!("Nothing was changed: {why}. The person can do it in a terminal: `sudo recab settings reset {shown}`."))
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
                "`path` is the whole path of one file in /etc, as /etc/chrony.conf.",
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
            .mode(0o644)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(LOCK)
    };
    let file = match open(true) {
        // Everybody may look, whatever was asked of this process: the server
        // asks this lock too.
        Ok(file) => file
            .set_permissions(fs::Permissions::from_mode(0o644))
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

/// Both locks, so that from here to the restart nobody begins to write to
/// either root.
pub(crate) fn all_rests() -> Result<(Option<File>, File), Failure> {
    let recab = match roots() {
        Ok(Roots::One) => nobody_writes()?,
        _ => Some(nobody_begins()?),
    };
    Ok((recab, recipe_rests()?))
}

/// How long the answer has to reach the person before the restart.
pub(crate) const BEFORE_RESTART: Duration = Duration::from_secs(5);
