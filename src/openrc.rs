//! What OpenRC says of its services: their scripts, the runlevels they are in,
//! their state and what they need of each other. Behind the feature `system`.
//!
//! All of it is read from OpenRC's own files, as it finds them itself, and no
//! script is run for it: a script is a program of root's, and a look is no
//! reason to start one. What an agent may do with a service is in
//! [`crate::limits`].

use crate::ops;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(crate) const STATE: &str = "/run/openrc";
const RUNLEVELS: &str = "/etc/runlevels";
/// Where OpenRC looks for `init.d`, `conf.d` and `rc.conf`, in this order
/// (`RC_PATH` of a script). The first script of a name counts, and every
/// setting.
const FOLDERS: &[&str] = &[
    "/etc/rc",
    "/etc",
    "/usr/local/rc",
    "/usr/local",
    "/usr/libexec/rc",
    STATE,
];
/// The runlevels that a start of the computer goes through.
pub(crate) const STARTING: [&str; 3] = ["sysinit", "boot", "default"];

/// The name of a service without the suffix it has on other systems, where it
/// can be one here: no path, no option, and no instance.
pub(crate) fn name_of(unit: &str) -> Option<&str> {
    let name = unit.strip_suffix(".service").unwrap_or(unit);
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_.+-".contains(&byte);
    (name.len() <= 128
        && name
            .bytes()
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric() || first == b'_')
        && name.bytes().all(plain))
    .then_some(name)
}

/// The names in a folder; none where it is not there.
pub(crate) fn names_in(folder: &Path) -> BTreeSet<String> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

/// Whether OpenRC takes this file for a service's script.
fn is_script(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|about| about.is_file() && about.permissions().mode() & 0o111 != 0)
        && ops::read_regular(path).is_ok_and(|text| {
            let first = text.split(|byte| *byte == b'\n').next().unwrap_or_default();
            let first = String::from_utf8_lossy(first);
            first.strip_prefix("#!").is_some_and(|program| {
                program.split_whitespace().next().is_some_and(|program| {
                    program.ends_with("/openrc-run") || program.ends_with("/runscript")
                })
            })
        })
}

/// The script of a service. Of one that runs it is the one it was started with,
/// which OpenRC keeps as a link.
pub(crate) fn script(name: &str) -> Option<PathBuf> {
    ["started", "inactive"]
        .iter()
        .find_map(|state| fs::read_link(Path::new(STATE).join(state).join(name)).ok())
        .into_iter()
        .chain(
            FOLDERS
                .iter()
                .map(|folder| Path::new(folder).join("init.d").join(name))
                .filter(|path| fs::metadata(path).is_ok()),
        )
        .next()
        .filter(|path| is_script(path))
}

/// Every service there is.
pub(crate) fn names() -> BTreeSet<String> {
    FOLDERS
        .iter()
        .flat_map(|folder| names_in(&Path::new(folder).join("init.d")))
        .filter(|name| name_of(name) == Some(name) && script(name).is_some())
        .collect()
}

/// The files with settings that OpenRC reads before a service's script, also
/// for one runlevel only (`NAME.boot`), and for `net.eth0` those of `net`.
pub(crate) fn settings(name: &str) -> Vec<PathBuf> {
    let first = name.split('.').next().unwrap_or(name);
    let own = |file: &str| {
        [first, name].iter().any(|name| {
            file.strip_prefix(name)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        })
    };
    let mut files = Vec::new();
    for folder in FOLDERS.iter().map(Path::new) {
        files.push(folder.join("rc.conf"));
        let all = folder.join("rc.conf.d");
        files.extend(names_in(&all).iter().map(|file| all.join(file)));
        let each = folder.join("conf.d");
        files.extend(
            names_in(&each)
                .iter()
                .filter(|file| own(file))
                .map(|file| each.join(file)),
        );
    }
    files.retain(|file| fs::symlink_metadata(file).is_ok());
    files
}

/// A script's text with the service's name where it stands as a variable.
pub(crate) fn with_name(text: &str, name: &str) -> String {
    ["${RC_SVCNAME}", "$RC_SVCNAME", "${SVCNAME}", "$SVCNAME"]
        .iter()
        .fold(text.to_string(), |text, variable| text.replace(variable, name))
}

/// What a service says it is, in its `description=` line. The name may stand in
/// it as a variable; of one with anything else to work out nothing is said.
pub(crate) fn description(name: &str) -> String {
    let text = script(name)
        .and_then(|path| ops::read_regular(&path).ok())
        .unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let Some(said) = text
        .lines()
        .find_map(|line| line.strip_prefix("description="))
    else {
        return String::new();
    };
    let said = said.trim();
    let said = ['"', '\'']
        .iter()
        .find_map(|quote| said.strip_prefix(*quote)?.split(*quote).next())
        .unwrap_or(said);
    let said = with_name(said, name);
    if said.contains(['$', '`']) {
        return String::new();
    }
    said.replace(char::is_control, " ")
}

/// Programs that run others: what they are called says nothing of a service.
const ANYBODYS: &[&str] = &["sh", "bash", "ash", "env", "busybox", "perl", "openrc-run"];

/// What the programs of a service are called, as far as its script and its
/// settings say so in a way that can be read without running them.
pub(crate) fn programs(name: &str) -> BTreeSet<String> {
    let mut variables = BTreeMap::from([
        ("RC_SVCNAME".to_string(), name.to_string()),
        ("SVCNAME".to_string(), name.to_string()),
    ]);
    let mut named = Vec::new();
    for file in settings(name).into_iter().chain(script(name)) {
        let text = ops::read_regular(&file).unwrap_or_default();
        for line in String::from_utf8_lossy(&text).lines().map(str::trim) {
            if line.starts_with('#') {
                continue;
            }
            let line = line.replace(['"', '\''], "");
            if let Some((variable, value)) = line.split_once('=') {
                if !variable.is_empty()
                    && variable
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                {
                    // The settings come first, and a script keeps to them.
                    variables
                        .entry(variable.to_string())
                        .or_insert_with(|| value.to_string());
                }
            }
            let words: Vec<&str> = line.split_whitespace().collect();
            named.extend(
                words
                    .windows(2)
                    .filter(|pair| matches!(pair[0], "--exec" | "-x" | "--startas" | "-a"))
                    .map(|pair| pair[1].to_string()),
            );
        }
    }
    named.extend(variables.get("command").cloned());
    named
        .iter()
        .filter_map(|word| spelled_out(word, &variables, 4))
        .filter_map(|word| {
            let program = word.split_whitespace().next()?.rsplit('/').next()?;
            (!program.is_empty() && !ANYBODYS.contains(&program) && !program.starts_with("python"))
                .then(|| program.to_string())
        })
        .collect()
}

/// A word of a script with its variables filled in; None where that takes more
/// than their plain values. At most `deep` in one another.
fn spelled_out(word: &str, variables: &BTreeMap<String, String>, deep: u8) -> Option<String> {
    let Some((before, rest)) = word.split_once('$') else {
        return (!word.contains('`')).then(|| word.to_string());
    };
    let part = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let braced = rest.strip_prefix('{');
    let from = braced.unwrap_or(rest);
    let (variable, after) = from.split_at(from.find(|c| !part(c)).unwrap_or(from.len()));
    let (usual, after) = match braced {
        Some(_) => {
            let (usual, after) = after.split_once('}')?;
            (usual.strip_prefix(":-").or(usual.strip_prefix(":=")), after)
        }
        None => (None, after),
    };
    if variable.is_empty() {
        return None;
    }
    let value = variables
        .get(variable)
        .filter(|_| deep > 0)
        .and_then(|value| spelled_out(value, variables, deep - 1))
        .filter(|value| !value.is_empty())
        .or_else(|| spelled_out(usual?, variables, deep.checked_sub(1)?))?;
    Some(format!(
        "{before}{value}{}",
        spelled_out(after, variables, deep)?
    ))
}

/// The runlevels a service is in, also through one that another holds.
pub(crate) fn runlevels(name: &str) -> BTreeSet<String> {
    names_in(Path::new(RUNLEVELS))
        .into_iter()
        .filter(|level| {
            let folder = Path::new(RUNLEVELS).join(level);
            names_in(&folder).iter().any(|entry| {
                entry == name
                    || (folder.join(entry).is_dir()
                        && names_in(&Path::new(RUNLEVELS).join(entry)).contains(name))
            })
        })
        .collect()
}

/// `enabled` where the service starts with the computer, or ends with it.
pub(crate) fn enabled(name: &str) -> &'static str {
    let levels = runlevels(name);
    if STARTING.iter().any(|level| levels.contains(*level)) || levels.contains("shutdown") {
        "enabled"
    } else {
        "disabled"
    }
}

pub(crate) fn is(name: &str, state: &str) -> bool {
    fs::symlink_metadata(Path::new(STATE).join(state).join(name)).is_ok()
}

/// Whether a service runs, or is on its way there or from there.
pub(crate) fn up(name: &str) -> bool {
    ["started", "starting", "stopping", "inactive"]
        .iter()
        .any(|state| is(name, state))
}

/// What `rc-status --crashed` is told to do: name the services whose program is
/// gone. With none it says nothing and ends with 1.
pub(crate) const CRASHED: &str = "--crashed";

/// What recab found once the start of the computer had ended, on a system with
/// two roots.
const AT_START: &str = "/run/recab/started.json";

/// What says that a service failed, beside its own state.
#[derive(Default)]
pub(crate) struct Failures {
    /// The names from `rc-status`.
    crashed: BTreeSet<String>,
    /// The services that were not up when this start of the computer had ended.
    /// None where nobody looked.
    at_start: Option<BTreeSet<String>>,
}

impl Failures {
    pub(crate) fn read(crashed: BTreeSet<String>) -> Failures {
        #[derive(serde::Deserialize)]
        struct Started {
            boot_id: String,
            verdict: String,
            #[serde(default)]
            failed: BTreeSet<String>,
            #[serde(default)]
            failed_unlisted: Option<String>,
        }
        let this = fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
        let at_start = ops::read_regular(Path::new(AT_START))
            .ok()
            .and_then(|text| serde_json::from_slice::<Started>(&text).ok())
            // While the computer starts, and where recab could not look, the
            // list is empty and says nothing.
            .filter(|found| {
                found.boot_id.trim() == this.trim()
                    && found.verdict != "starting"
                    && found.failed_unlisted.is_none()
            })
            .map(|found| found.failed);
        Failures { crashed, at_start }
    }
}

/// The state of a service in the two words that systemd has for it.
///
/// OpenRC forgets that a service did not start once the runlevel is reached.
/// Then recab's record of this start tells it, and without one nobody can: a
/// service that starts with the computer and is not up was stopped or did not
/// start, and that is what the second word says.
pub(crate) fn state(name: &str, failures: &Failures) -> (&'static str, &'static str) {
    if is(name, "starting") {
        ("activating", "starting")
    } else if is(name, "stopping") {
        ("deactivating", "stopping")
    } else if failures.crashed.contains(name) {
        ("failed", "crashed")
    } else if is(name, "started") {
        // One with a program that stays has a folder for it.
        (
            "active",
            if is(name, "daemons") {
                "running"
            } else {
                "exited"
            },
        )
    } else if is(name, "inactive") {
        // It waits for something, or has done its work and says so itself.
        (
            "active",
            if is(name, "daemons") {
                "waiting"
            } else {
                "exited"
            },
        )
    } else if is(name, "failed") {
        ("failed", "start-failed")
    } else {
        match &failures.at_start {
            Some(failed) if failed.contains(name) => ("failed", "start-failed"),
            None if reached() && missing(name) => ("inactive", "stopped-or-failed"),
            _ => ("inactive", "dead"),
        }
    }
}

/// Whether the computer's start has come to its end.
fn reached() -> bool {
    !Path::new(STATE).join("rc.starting").exists()
        && fs::read_to_string(Path::new(STATE).join("softlevel"))
            .is_ok_and(|level| !matches!(level.trim(), "" | "sysinit" | "boot" | "shutdown"))
}

fn missing(name: &str) -> bool {
    let levels = runlevels(name);
    STARTING.iter().any(|level| levels.contains(*level))
}

// --------------------------------------------------------------- dependencies

/// `deptree`: for each service, and each name that services stand in for as
/// `net`, the others by the kind of tie.
pub(crate) struct Ties(BTreeMap<String, BTreeMap<String, BTreeSet<String>>>);

impl Ties {
    /// None where OpenRC has made none yet.
    pub(crate) fn read() -> Option<Ties> {
        let text = fs::read_to_string(Path::new(STATE).join("deptree")).ok()?;
        // `depinfo_12_service='net'`, and then `depinfo_12_needsme_0='sshd'`.
        let mut names: BTreeMap<&str, &str> = BTreeMap::new();
        let mut ties = Ties(BTreeMap::new());
        for line in text.lines() {
            let (key, value) = line.strip_prefix("depinfo_")?.split_once('=')?;
            let value = value.strip_prefix('\'')?.strip_suffix('\'')?;
            let (number, kind) = key.split_once('_')?;
            if kind == "service" {
                names.insert(number, value);
                ties.0.entry(value.to_string()).or_default();
                continue;
            }
            let (kind, _) = kind.rsplit_once('_')?;
            ties.0
                .get_mut(*names.get(number)?)?
                .entry(kind.to_string())
                .or_default()
                .insert(value.to_string());
        }
        Some(ties)
    }

    pub(crate) fn knows(&self, name: &str) -> bool {
        self.0.contains_key(name)
    }

    fn of(&self, name: &str, kind: &str) -> impl Iterator<Item = &String> {
        self.0
            .get(name)
            .and_then(|kinds| kinds.get(kind))
            .into_iter()
            .flatten()
    }

    /// The names that a service stands in for.
    pub(crate) fn provides(&self, name: &str) -> BTreeSet<String> {
        self.of(name, "iprovide").cloned().collect()
    }

    /// What starts when these start, without them: what they need, want or use,
    /// and what waits for them. With `at_boot`, at the next start of the
    /// computer, when nothing runs yet; what starts then anyway is left out.
    ///
    /// For `net` OpenRC takes a service that is there, or else any that could
    /// be. So all of those count that it could take.
    pub(crate) fn come_along(&self, asked: &BTreeSet<String>, at_boot: bool) -> BTreeSet<String> {
        self.closure(asked, |name| {
            let mut next = BTreeSet::new();
            let provides = self.provides(name);
            let wanted = ["ineed", "iwant", "iuse"]
                .iter()
                .flat_map(|kind| self.of(name, kind).cloned())
                .chain(
                    provides
                        .iter()
                        .map(String::as_str)
                        .chain([name])
                        .flat_map(|name| names_in(&Path::new(STATE).join("scheduled").join(name))),
                );
            for other in wanted {
                let stand_ins: Vec<&String> = self.of(&other, "providedby").collect();
                let one_runs = !at_boot && stand_ins.iter().any(|name| up(name));
                next.extend(
                    stand_ins
                        .into_iter()
                        .filter(|name| !one_runs || !runlevels(name).is_empty())
                        .cloned(),
                );
                next.insert(other);
            }
            next.retain(|name| if at_boot { !missing(name) } else { !up(name) });
            next
        })
    }

    /// What stops when these stop, without them: what runs and needs them, or
    /// needs what they stand in for.
    pub(crate) fn go_along(&self, asked: &BTreeSet<String>) -> BTreeSet<String> {
        self.closure(asked, |name| {
            let mut next: BTreeSet<String> = self
                .provides(name)
                .iter()
                .map(String::as_str)
                .chain([name])
                .flat_map(|name| self.of(name, "needsme").cloned())
                .collect();
            next.retain(|name| up(name));
            next
        })
    }

    /// All that is reached with `next`, as far as it is a service with a script.
    fn closure(
        &self,
        asked: &BTreeSet<String>,
        next: impl Fn(&str) -> BTreeSet<String>,
    ) -> BTreeSet<String> {
        let mut seen = asked.clone();
        let mut ahead: Vec<String> = asked.iter().cloned().collect();
        while let Some(name) = ahead.pop() {
            for other in next(&name) {
                if seen.insert(other.clone()) {
                    ahead.push(other);
                }
            }
        }
        seen.retain(|name| !asked.contains(name) && script(name).is_some());
        seen
    }
}

/// Whether a script or a setting is newer than `deptree`. OpenRC then runs a
/// part of every script to make it anew, before it does what it was asked, and
/// goes by that one. It compares the same times.
pub(crate) fn ties_are_old() -> bool {
    let time = |path: &Path| fs::metadata(path).and_then(|about| about.modified()).ok();
    let Some(made) = time(&Path::new(STATE).join("deptree")) else {
        return true;
    };
    let newer = |path: &Path| time(path).is_some_and(|at: SystemTime| at > made);
    let mut files: Vec<PathBuf> = Vec::new();
    for folder in FOLDERS.iter().map(Path::new) {
        files.push(folder.join("rc.conf"));
        for part in ["init.d", "conf.d", "rc.conf.d"] {
            let part = folder.join(part);
            files.extend(names_in(&part).iter().map(|name| part.join(name)));
            files.push(part);
        }
    }
    // Files that a script names as its settings.
    let named = fs::read_to_string(Path::new(STATE).join("depconfig")).unwrap_or_default();
    files.extend(named.lines().map(PathBuf::from));
    files.iter().any(|path| newer(path))
}
