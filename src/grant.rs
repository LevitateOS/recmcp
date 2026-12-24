//! What a person has allowed the agent of an account to change in this system:
//! one grant per account, given and taken back with `recmcp allow`. Behind the
//! feature `system`.
//!
//! A grant is files of root's. `/var/lib/recmcp/grants/UID.json` ([`Grant`])
//! says what is allowed and until when. A rule of sudo's, or of doas's where
//! OpenRC runs the system, lets the account start `recmcp root-helper`, and
//! nothing else; where doas counts and sudo is there too, each has its rule.
//! What the helper does is its own to decide ([`crate::helper`]), and it reads
//! the grant each time. So a rule without its grant gives nothing.
//!
//! Both roots of a system share `/etc` and `/var`, and with them every grant.
//! recab saves `/etc` and can bring it back; so the rule may return after it
//! was taken away, and the grant may not.

use crate::account::{self, close_from, euid, user_info};
use crate::host::{self, as_admin, Admin, Init};
use crate::ops;
use crate::run::unix_secs;
use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Everyone may read what is allowed: the server of the account's agent does.
const GRANTS: &str = "/var/lib/recmcp/grants";
/// Held while grants and rules change, and for how long another one waits.
const ONE_AT_A_TIME: &str = "/run/recmcp-allow.lock";
const PATIENCE: Duration = Duration::from_secs(10);
const SCHEMA: u32 = 1;
/// A grant is far shorter.
const LONGEST: u64 = 4096;
/// How long a grant lasts when nobody says.
const USUAL: u64 = 8 * 60 * 60;
/// The longest that `--for` takes. Beyond it nobody means a time.
const LONGEST_TIME: u64 = 10 * 365 * 24 * 60 * 60;
/// The one argument the rule allows, as `main.rs` names the command.
pub const HELPER: &str = "root-helper";

/// How much of the system an agent may change. Each one holds those before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Nothing. It needs no grant, so no grant names it.
    Look,
    /// What is in the spare root.
    Prepare,
    /// The running system too, within what the helper's table says.
    Change,
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Level::Look => "look",
            Level::Prepare => "prepare",
            Level::Change => "change",
        })
    }
}

impl Level {
    /// The one command of the person's that gives this level.
    pub(crate) fn way_on(self) -> String {
        match self {
            Level::Change => format!("The person can allow this account's agent to change this system, for 8 hours, in a terminal: `{}`.", allow_command("change")),
            _ => format!("The person can allow this account's agent to prepare the spare root, for 8 hours, in a terminal: `{}`. With change in place of prepare, the agent may also start the spare root, undo settings, manage services and restart: then one command is enough.", allow_command("prepare")),
        }
    }
}

/// What a person types after `sudo` to start this program: `recmcp` where
/// sudo, which looks in the system's folders only, would find this one by that
/// name, else its whole path. The rule [`give`] writes names whichever ran.
pub fn typed() -> String {
    let program = crate::program();
    match (
        fs::canonicalize(ops::tool("recmcp")),
        fs::canonicalize(program),
    ) {
        (Ok(found), Ok(this)) if found == this => "recmcp".to_string(),
        _ => program.display().to_string(),
    }
}

/// `recmcp REST` as the person types it who has to be root for it, with `sudo`
/// or `doas` ([`as_admin`]).
pub fn this_as_admin(rest: &str) -> String {
    as_admin(&format!("{} {rest}", typed()))
}

/// `recmcp allow WHAT` as the person types it.
pub(crate) fn allow_command(what: &str) -> String {
    this_as_admin(&format!("allow {what}"))
}

/// A text that was written with `sudo recmcp`, or already has `doas` there,
/// naming this program.
pub(crate) fn naming_this(text: &str) -> String {
    let this = format!("`{} ", as_admin(&typed()));
    text.replace("`sudo recmcp ", &this)
        .replace("`doas recmcp ", &this)
}

/// `UID.json`. A field that is missing or that this program does not know
/// makes it no grant.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    schema_version: u32,
    pub uid: u32,
    pub name: String,
    pub level: Level,
    /// Unix seconds.
    pub granted: u64,
    /// Unix seconds; null is "until removed". It must be said, so that a grant
    /// that lost it does not last for ever.
    #[serde(deserialize_with = "Option::deserialize")]
    pub until: Option<u64>,
}

/// What there is for an account.
pub enum Found {
    Nothing,
    /// A file that counts as no grant, and why.
    Odd(String),
    /// One whose time is over.
    Ended(Grant),
    Valid(Grant),
}

impl Found {
    /// The grant, or what the person can do about there being none: give one of
    /// the level that is `needed`.
    pub fn valid(self, needed: Level) -> Result<Grant, String> {
        let way_on = needed.way_on();
        match self {
            Found::Valid(grant) => Ok(grant),
            Found::Nothing => Err(format!(
                "This account has no grant to change the system. {way_on}"
            )),
            Found::Odd(why) => Err(format!(
                "The grant of this account does not count, because {why}. {way_on}"
            )),
            Found::Ended(grant) => Err(format!(
                "The grant of this account ended on {}. {way_on}",
                moment(grant.until.unwrap_or_default())
            )),
        }
    }
}

fn grant_file(uid: u32) -> PathBuf {
    Path::new(GRANTS).join(format!("{uid}.json"))
}

/// The folder of the rules, and what comes after the number in a rule's name.
/// doas reads no file there without that ending, and sudo none with a dot.
fn rules(admin: Admin) -> (&'static str, &'static str) {
    match admin {
        Admin::Sudo => ("/etc/sudoers.d", ""),
        Admin::Doas => ("/etc/doas.d", ".conf"),
    }
}

fn rule_file(admin: Admin, uid: u32) -> PathBuf {
    let (folder, ending) = rules(admin);
    Path::new(folder).join(format!("recmcp-{uid}{ending}"))
}

/// The tools that count here, each with a rule for a grant: the one this system
/// goes by, and beside doas also sudo where it is there.
fn counting() -> Vec<Admin> {
    match host::admin() {
        Admin::Doas if Path::new(&ops::tool("sudo")).exists() => vec![Admin::Doas, Admin::Sudo],
        admin => vec![admin],
    }
}

/// Where a rule may be. Beside doas also sudo's, when sudo is gone since.
fn kept() -> &'static [Admin] {
    match host::admin() {
        Admin::Sudo => &[Admin::Sudo],
        Admin::Doas => &[Admin::Doas, Admin::Sudo],
    }
}

/// The grant of an account, as it counts now.
pub fn find(uid: u32) -> Found {
    let grant = match read(uid) {
        Ok(Some(grant)) => grant,
        Ok(None) => return Found::Nothing,
        Err(why) => return Found::Odd(why),
    };
    let now = unix_secs();
    // With a clock that was set back an ended grant would come back to life.
    if grant.granted > now {
        return Found::Odd(format!(
            "it was given on {}, which is still to come by this computer's clock",
            moment(grant.granted)
        ));
    }
    if grant.until.is_some_and(|until| until <= now) {
        return Found::Ended(grant);
    }
    Found::Valid(grant)
}

/// None when there is no file; an error says what is wrong with it.
fn read(uid: u32) -> Result<Option<Grant>, String> {
    let path = grant_file(uid);
    let shown = path.display();
    root_alone(Path::new(GRANTS))?;
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{shown} cannot be opened ({error})")),
    };
    // Of the file that is open, whatever has its name by now.
    let about = file
        .metadata()
        .map_err(|error| format!("{shown} cannot be read ({error})"))?;
    if !about.is_file() || about.uid() != 0 || about.mode() & 0o022 != 0 {
        return Err(format!("{shown} is not a file that only root can write"));
    }
    let mut text = String::new();
    file.take(LONGEST + 1)
        .read_to_string(&mut text)
        .map_err(|error| format!("{shown} cannot be read ({error})"))?;
    if text.len() as u64 > LONGEST {
        return Err(format!("{shown} is too long"));
    }
    let grant: Grant = serde_json::from_str(&text)
        .map_err(|error| format!("{shown} is not a grant this recmcp knows ({error})"))?;
    if grant.schema_version != SCHEMA || grant.level == Level::Look {
        return Err(format!("{shown} is not a grant this recmcp knows"));
    }
    if grant.uid != uid {
        return Err(format!("{shown} is for the account number {}", grant.uid));
    }
    // A number is given out again once its account is gone.
    let name = user_info(uid).map(|info| info.name);
    if name.as_ref() != Some(&grant.name) {
        return Err(format!(
            "it was given to `{}`, and {uid} is now {}",
            grant.name,
            name.map_or("nobody".to_string(), |name| format!("`{name}`"))
        ));
    }
    Ok(Some(grant))
}

/// What the agent of this account may do, for the tools to say.
#[derive(Debug, Clone, Serialize)]
pub struct Standing {
    pub level: Level,
    /// Until when, in Unix seconds. With a grant, null is "until removed".
    pub until: Option<u64>,
    /// Without a grant: why, and the way to one.
    pub why: Option<String>,
    /// This account starts any program as root without a password, so nothing
    /// here holds it back.
    pub free_sudo: bool,
    /// The person allowed another recmcp than this one, so the level is `look`.
    #[serde(skip)]
    pub other_program: bool,
}

/// What this process's account may do now.
pub fn standing() -> Standing {
    let mut other = false;
    let (level, until, why) = match find(euid()).valid(least()) {
        Ok(grant) => match other_program(&grant) {
            None => (grant.level, grant.until, None),
            Some(why) => {
                other = true;
                (Level::Look, None, Some(why))
            }
        },
        Err(why) => (Level::Look, None, Some(why)),
    };
    Standing {
        level,
        until,
        why,
        free_sudo: free_sudo(),
        other_program: other,
    }
}

/// Why sudo or doas would not start the helper although there is this grant:
/// the rule names another recmcp than the running one. None where it names this
/// one, and where that cannot be told.
pub(crate) fn other_program(grant: &Grant) -> Option<String> {
    // Asked once per grant, as `recmcp allow` writes the rule with it: each
    // time may be a line in the log.
    static ASKED: Mutex<Option<(u64, Option<String>)>> = Mutex::new(None);
    let starter = host::starter();
    if free_with(starter) {
        return None;
    }
    let mut asked = ASKED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((granted, why)) = &*asked {
        if *granted == grant.granted {
            return why.clone();
        }
    }
    let why = match starter {
        Admin::Sudo => named_elsewhere(grant),
        Admin::Doas => doas_refuses(grant),
    };
    *asked = Some((grant.granted, why.clone()));
    why
}

/// With sudo, which lists the programs that an account's rules name.
fn named_elsewhere(grant: &Grant) -> Option<String> {
    let named = named_by_sudo();
    let this = fs::canonicalize(crate::program()).ok()?;
    let other = named.first()?;
    if named
        .iter()
        .any(|path| fs::canonicalize(path).is_ok_and(|path| path == this))
    {
        return None;
    }
    Some(format!(
        "The person allowed the agent of this account the level `{}` for `{}`, but this agent uses `{}`, and sudo does not start that one as root for it. To allow this one, in a terminal: `{}`.",
        grant.level,
        other.display(),
        crate::program().display(),
        allow_command(&grant.level.to_string())
    ))
}

/// With doas, which lists nothing, and whose rules only root can read: an
/// account cannot learn which program its rule names, only whether doas starts
/// this one. So the helper is started with no request, which it answers without
/// doing anything. From a session of its own, so that doas remembers no
/// password.
fn doas_refuses(grant: &Grant) -> Option<String> {
    let mut command = Command::new(ops::tool("doas"));
    command
        .arg("-n")
        .arg(crate::program())
        .arg(HELPER)
        .current_dir("/")
        .stdin(Stdio::null());
    unsafe {
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    let out = command.output().ok()?;
    // Only what doas says when no rule fits, and when the last one that fits
    // asks for the password. Anything else that keeps doas from working, as a
    // faulty file of rules or a caller without set-user-ID programs, is not
    // about the grant: [`crate::helper`] then says it in doas's own words.
    let refused = out.status.code() == Some(1)
        && out.stdout.is_empty()
        && [
            &b"doas: Operation not permitted\n"[..],
            b"doas: Authentication required\n",
        ]
        .contains(&&out.stderr[..]);
    if !refused {
        return None;
    }
    Some(format!(
        "The person allowed the agent of this account the level `{}`, but doas does not start `{}`, which this agent uses, as root for it: the rule names another recmcp, or a rule after it asks for the password. To allow this one, in a terminal: `{}`. If that changes nothing, it is a rule after it: in doas the last one that fits decides, and the files in /etc/doas.d come in the order of their names.",
        grant.level,
        crate::program().display(),
        // The whole path: without a rule for the command itself, doas looks for
        // a bare name in the person's own PATH, and may find the other one.
        as_admin(&format!("{} allow {}", crate::program().display(), grant.level))
    ))
}

/// The programs that this account's sudo rules let it start as a root helper.
/// The rules themselves only root can read, but `sudo -l` lists them, with no
/// password for an account that has such a rule. (`sudo -l COMMAND` would not
/// do: it also says yes to what takes a password.)
fn named_by_sudo() -> Vec<PathBuf> {
    let listed = Command::new(ops::tool("sudo"))
        .args(["-k", "-n", "-l"])
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let Ok(listed) = listed else {
        return Vec::new();
    };
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    let words: Vec<&str> = listed
        .split_whitespace()
        .map(|word| word.trim_end_matches(','))
        .collect();
    words
        .windows(2)
        .filter(|pair| pair[1] == HELPER && pair[0].starts_with('/'))
        .map(|pair| PathBuf::from(pair[0]))
        .filter(|path| path.file_name().is_some_and(|name| name == "recmcp"))
        .collect()
}

/// Whether sudo or doas, whichever counts here, starts any program for this
/// account without asking.
fn free_sudo() -> bool {
    counting().into_iter().any(free_with)
}

/// Whether this one does. `true` is the program nobody writes a rule for, so a
/// yes to it is a yes to all.
///
/// `-n` asks nobody and tries no password. `-k` before a command looks away
/// from a password given a moment ago and leaves what sudo remembers as it is.
/// What stays is the line in sudo's log, so it is asked once per process.
/// doas has no such option. It remembers a password for one terminal and its
/// session, so it is asked from a session without one.
fn free_with(admin: Admin) -> bool {
    static SUDO: OnceLock<bool> = OnceLock::new();
    static DOAS: OnceLock<bool> = OnceLock::new();
    let free = match admin {
        Admin::Sudo => &SUDO,
        Admin::Doas => &DOAS,
    };
    *free.get_or_init(|| {
        let mut command = Command::new(ops::tool(admin.name()));
        match admin {
            Admin::Sudo => command.args(["-k", "-n"]),
            Admin::Doas => unsafe {
                command.arg("-n").pre_exec(|| match libc::setsid() {
                    -1 => Err(io::Error::last_os_error()),
                    _ => Ok(()),
                })
            },
        }
        .arg(ops::tool("true"))
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
    })
}

// ------------------------------------------------------------- what is root's

/// Where a path leads, if root alone decides that and what is there: each
/// folder, link and file on the way is root's, and nobody else can write to it
/// (an access list that lets somebody shows in the mode as well). Of what does
/// not exist, the folders that do count: nobody else can make it.
pub(crate) fn root_alone(path: &Path) -> Result<PathBuf, String> {
    let mut here = PathBuf::from("/");
    let mut ahead: Vec<OsString> = Vec::new();
    let mut links = 0;
    let shown = path.display();
    if !path.is_absolute() {
        return Err(format!("{shown} is not a whole path"));
    }
    let push = |ahead: &mut Vec<OsString>, path: &Path| {
        ahead.extend(path.components().rev().filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_owned()),
            Component::ParentDir => Some("..".into()),
            _ => None,
        }))
    };
    push(&mut ahead, path);
    let others = |at: &Path, about: &fs::Metadata| {
        if about.uid() != 0 {
            return Err(format!(
                "{} belongs to another account than root",
                at.display()
            ));
        }
        // A link has no mode of its own; its folder says who can replace it.
        if !about.is_symlink() && about.mode() & 0o022 != 0 {
            return Err(format!("others than root can write to {}", at.display()));
        }
        Ok(())
    };
    let look = |at: &Path| fs::symlink_metadata(at);
    others(
        &here,
        &look(&here).map_err(|error| format!("/ cannot be read ({error})"))?,
    )?;
    while let Some(next) = ahead.pop() {
        if next == ".." {
            here.pop();
            continue;
        }
        let at = here.join(&next);
        let about = match look(&at) {
            Ok(about) => about,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(ahead.iter().rev().fold(at, |at, part| at.join(part)));
            }
            Err(error) => return Err(format!("{} cannot be read ({error})", at.display())),
        };
        others(&at, &about)?;
        if !about.is_symlink() {
            here = at;
            continue;
        }
        links += 1;
        if links > 40 {
            return Err(format!("{shown} leads through too many links"));
        }
        let target = fs::read_link(&at)
            .map_err(|error| format!("{} cannot be read ({error})", at.display()))?;
        if target.is_absolute() {
            here = PathBuf::from("/");
        }
        push(&mut ahead, &target);
    }
    Ok(here)
}

/// How many roots this installation has, and with that where a change of the
/// system's software goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Roots {
    /// Into the spare one; the running one stays as it is.
    Two,
    /// Into the running one, because there is no other.
    One,
}

/// Which of the two this is. Recipe goes by the word the kernel was started
/// with, and recab by the file in the root and by its record of the
/// installation. Each kind is seen by all of them together: where they differ,
/// one program would write to the running root what another one takes for the
/// spare one, so then it is neither, and nothing is changed.
pub(crate) fn roots() -> Result<Roots, String> {
    const MARKER: &str = "/usr/lib/recab/immutable";
    const RECORD: &str = "/var/lib/recab/installation.json";
    let started = fs::read_to_string("/proc/cmdline")
        .map_err(|error| format!("/proc/cmdline cannot be read ({error})"))?;
    let word = started
        .split_whitespace()
        .any(|word| word == "recab.immutable");
    // A person may not see the record. Root does, and the helper asks again.
    let (marker, record) = (Path::new(MARKER).exists(), Path::new(RECORD).exists());
    let said =
        |what: &str, there: bool| format!("{what} {}", if there { "is there" } else { "is not" });
    match (word, marker, record) {
        (true, true, _) => Ok(Roots::Two),
        (false, false, false) => Ok(Roots::One),
        _ => Err(format!(
            "it cannot be told whether this system runs with two roots or with one: {}, {} and {}. `{}` in a terminal says more",
            said("the word `recab.immutable` it starts with", word),
            said(MARKER, marker),
            said(RECORD, record),
            as_admin("recab status")
        )),
    }
}

/// The first level that changes anything of the system here.
pub fn least() -> Level {
    match roots() {
        Ok(Roots::Two) => Level::Prepare,
        _ => Level::Change,
    }
}

/// Whether the helper can do its work here: apart from the session of whoever
/// asked, where a change would be theirs to stop and to end halfway. On systemd
/// that is a unit of the system manager, on OpenRC a process that leaves
/// everything of theirs behind ([`crate::apart`]).
pub(crate) fn can_work() -> Result<(), String> {
    let there = |name: &str| Path::new(&ops::tool(name)).exists();
    let works = match host::init() {
        Init::Systemd => there("systemd-run"),
        Init::Openrc => host::admin() == Admin::Doas,
        Init::Other => false,
    };
    if works {
        return Ok(());
    }
    Err(format!("an agent's change runs in a unit of systemd, or on OpenRC in a process that doas starts, where the account of the agent cannot stop it halfway, and this system has neither. The person can do the same with {} in a terminal: `recipe --system install NAME`, and with two roots `recab copy` and `recab update`", host::admin().name()))
}

/// A lock that only root can hold: anybody can lock a file they can read, and
/// this one nobody else can open. None when it is not free within `patience`.
pub(crate) fn lock(path: &str, patience: Duration) -> io::Result<Option<File>> {
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let until = Instant::now() + patience;
    while unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        if Instant::now() >= until {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Ok(Some(file))
}

/// One line in the system's log about what an account was given or did. The
/// folders of runs keep the newest only, and this keeps all.
pub(crate) fn note(uid: u32, what: &str) {
    let name = user_info(uid).map_or("nobody".to_string(), |info| info.name);
    let line = format!("recmcp[{}]: {name} ({uid}): {what}", std::process::id());
    // What an agent sent stays one line.
    let line = line.replace(
        |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
        " ",
    );
    if let Err(error) = record(&line) {
        // `eprintln` would end the program where nobody reads it.
        let _ = writeln!(io::stderr(), "recmcp: {RECORD} was not written: {error:#}");
    }
    // Not with the C library's `syslog`, which cuts a line off at 1 KiB.
    let line = format!("<{}>{line}", libc::LOG_AUTHPRIV | libc::LOG_NOTICE);
    let _ = UnixDatagram::unbound().and_then(|log| {
        log.set_write_timeout(Some(Duration::from_secs(2)))?;
        log.send_to(line.as_bytes(), "/dev/log")
    });
}

/// The same lines in a file that root alone writes, where OpenRC runs the
/// system: any account can write into the log there under any name, and that log
/// cuts a line off at 255 bytes. Who may read the log may read this.
const RECORD: &str = "/var/log/recmcp.log";
/// Held while a full one gets its other name.
const RECORDING: &str = "/run/recmcp-record.lock";
/// Longer than this, it becomes `recmcp.log.1`, in place of the one before.
const FULL: u64 = 1024 * 1024;

fn record(line: &str) -> anyhow::Result<()> {
    if euid() != 0 || host::init() != Init::Openrc {
        return Ok(());
    }
    // In a folder where others could write, the name could lead anywhere.
    let folder = root_alone(Path::new("/var/log")).map_err(anyhow::Error::msg)?;
    let path = folder.join("recmcp.log");
    // Without the lock the line is written all the same, and the size waits.
    let one = lock(RECORDING, Duration::from_secs(1)).ok().flatten();
    if one.is_some() && fs::symlink_metadata(&path).is_ok_and(|about| about.len() >= FULL) {
        fs::rename(&path, folder.join("recmcp.log.1"))?;
    }
    let mut file = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(&path)?;
    anyhow::ensure!(file.metadata()?.is_file(), "it is no file");
    let wheel = fs::read_to_string("/etc/group")?.lines().find_map(|line| {
        let mut fields = line.split(':');
        (fields.next()? == "wheel").then(|| fields.nth(1)?.parse().ok())?
    });
    if let Some(wheel) = wheel {
        std::os::unix::fs::fchown(&file, Some(0), Some(wheel))?;
        file.set_permissions(Permissions::from_mode(0o640))?;
    }
    file.write_all(format!("{} {line}\n", with_zone(unix_secs())).as_bytes())?;
    Ok(())
}

// ------------------------------------------------------------- `recmcp allow`

/// What `recmcp allow` is told.
#[derive(Debug, clap::Args)]
pub struct Asked {
    /// What the agent may do from now on. Without it: list what is allowed.
    level: Option<Choice>,

    /// How long, as 30m, 8h or 30d. Without it: 8h.
    #[arg(long = "for", value_name = "TIME", value_parser = duration, conflicts_with = "until_removed")]
    time: Option<u64>,

    /// Until `recmcp allow none`.
    #[arg(long)]
    until_removed: bool,

    /// The account, when it is not the one that used sudo or doas.
    #[arg(long, value_name = "NAME", requires = "level")]
    account: Option<String>,

    /// List as JSON.
    #[arg(long, conflicts_with = "level")]
    json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, clap::ValueEnum)]
enum Choice {
    /// Copy the running system to the spare root, install a release there, and install, update and remove system software there
    Prepare,
    /// Also: start the spare root, undo settings, start and stop services, open and close ports, restart. With one root: install, update and remove system software
    Change,
    /// Nothing any more
    None,
}

fn duration(text: &str) -> Result<u64, String> {
    let wrong = || "give a number and m, h or d, as 30m, 8h or 30d".to_string();
    let unit = match text.chars().last() {
        Some('m') => 60,
        Some('h') => 60 * 60,
        Some('d') => 24 * 60 * 60,
        _ => return Err(wrong()),
    };
    let number = &text[..text.len() - 1];
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(wrong());
    }
    number
        .parse::<u64>()
        .ok()
        .and_then(|number| number.checked_mul(unit))
        .filter(|seconds| (1..=LONGEST_TIME).contains(seconds))
        .ok_or_else(|| "that is no time a grant can last; `--until-removed` has no end".to_string())
}

/// `recmcp allow`, which the person runs themselves.
pub fn allow(asked: Asked) -> anyhow::Result<()> {
    let Some(choice) = asked.level else {
        if asked.time.is_some() || asked.until_removed {
            bail!(
                "Say what to allow: `{}`.",
                allow_command(&least().to_string())
            );
        }
        return list(asked.json);
    };
    if choice == Choice::None && (asked.time.is_some() || asked.until_removed) {
        bail!("`none` takes no time: it is at once.");
    }
    if euid() != 0 {
        let word = match choice {
            Choice::None => "none",
            Choice::Prepare => "prepare",
            Choice::Change => "change",
        };
        bail!("This needs root. Run `{}`.", allow_command(word));
    }
    as_root()?;
    let (uid, name) = account_of(asked.account.as_deref())?;
    match choice {
        Choice::None => {
            // At once, whoever holds a lock and whatever the disk is doing.
            let taken = remove(uid, "taken back")?;
            println!("The agent of `{name}` may no longer change this system. A run it has started goes on to its end.");
            println!(
                "This took back recmcp's grant only: other {} rights of `{name}` are as they were.",
                host::admin().name()
            );
            if taken {
                on_disk()?;
            }
            // One that was being written at that moment came after it.
            match one_at_a_time() {
                Ok(_one) => {
                    if remove(uid, "taken back")? {
                        on_disk()?;
                    }
                    tidy();
                }
                Err(error) => eprintln!("{error:#}, to be sure."),
            }
            Ok(())
        }
        Choice::Prepare | Choice::Change => {
            let _one = one_at_a_time()?;
            tidy();
            let granted = unix_secs();
            let until = (!asked.until_removed).then(|| granted + asked.time.unwrap_or(USUAL));
            let grant = Grant {
                schema_version: SCHEMA,
                uid,
                name,
                level: if choice == Choice::Change {
                    Level::Change
                } else {
                    Level::Prepare
                },
                granted,
                until,
            };
            give(&grant)?;
            explain(&grant);
            Ok(())
        }
    }
}

/// What this process got from whoever used sudo or doas, and needs none of: the
/// programs it starts find their own way.
pub(crate) fn as_root() -> anyhow::Result<()> {
    unsafe { libc::umask(0o022) };
    std::env::set_current_dir("/").context("could not go to /")?;
    close_from(3).context("could not close the files this program was given")
}

/// Who used sudo or doas, as it says it: sudo by number, doas by name.
pub(crate) enum User {
    Number(u32),
    Name(String),
}

/// Each of them sets its own variable itself, whatever the caller had in it,
/// but may let the other one's through as the caller set it. On a system with
/// sudo only sudo's counts. On one with doas either may have started this
/// program, so a single one is from the tool that ran, and two leave it open:
/// then, as with none, or with a number that is none, there is no answer.
pub(crate) fn who_used() -> Option<User> {
    let number = |uid: OsString| uid.to_str()?.parse().ok().map(User::Number);
    let sudo = std::env::var_os("SUDO_UID");
    match host::admin() {
        Admin::Sudo => number(sudo?),
        Admin::Doas => match (sudo, std::env::var_os("DOAS_USER")) {
            (Some(uid), None) => number(uid),
            (None, Some(name)) => name.into_string().ok().map(User::Name),
            _ => None,
        },
    }
}

/// The account a grant is for: the one that was named, else the one that used
/// sudo or doas ([`who_used`]).
pub(crate) fn account_of(named: Option<&str>) -> anyhow::Result<(u32, String)> {
    let with = host::admin().name();
    let whose = || {
        format!("Whose agent is it? Run this with {with} from that account, or name it with `--account NAME`.")
    };
    let user = match named {
        Some(name) => User::Name(name.to_string()),
        None => who_used().with_context(whose)?,
    };
    let (uid, name) = match user {
        User::Name(name) => {
            let account = account::named(&name)?
                .ok_or_else(|| anyhow::anyhow!("There is no account `{name}` here."))?;
            (account.uid, name)
        }
        User::Number(uid) => {
            let info = user_info(uid).with_context(|| format!("{uid} is no account here."))?;
            (uid, info.name)
        }
    };
    if user_info(uid).map(|info| info.name).as_deref() != Some(name.as_str()) {
        bail!("The account `{name}` shares its number {uid} with another one, so nobody could tell whose agent it is.");
    }
    // Root and the system's own below 1000; the passing ones of systemd, and
    // `nobody`, at the top of the first 65536.
    if uid < 1000 || (61184..=65535).contains(&uid) || uid == u32::MAX {
        bail!("`{name}` is an account of the system's own, not a person's. Name a person's account: `--account NAME`.");
    }
    // These stand in the rules as they are. One in capitals would be an alias
    // in sudo's, and others mean something else.
    let first = |byte: u8| byte.is_ascii_lowercase() || byte == b'_';
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte);
    if !name.bytes().next().is_some_and(first) || !name.bytes().all(plain) || name.len() > 64 {
        bail!("The name `{name}` would mean something else in a {with} rule, so it can have no grant. An account with a name of small letters, digits, `_`, `.` and `-` can.");
    }
    Ok((uid, name))
}

/// Two at once would undo half of each other.
fn one_at_a_time() -> anyhow::Result<File> {
    lock(ONE_AT_A_TIME, PATIENCE)
        .with_context(|| format!("could not lock {ONE_AT_A_TIME}"))?
        .with_context(|| {
            format!(
                "Another `recmcp allow` has not ended for {} seconds. Run this again when it has",
                PATIENCE.as_secs()
            )
        })
}

fn give(grant: &Grant) -> anyhow::Result<()> {
    let program = crate::program();
    let wrong = |why: String| anyhow::anyhow!("Nothing was allowed: {why}.");
    let roots = roots().map_err(wrong)?;
    if roots == Roots::One && grant.level == Level::Prepare {
        return Err(wrong(naming_this("this installation has one root, so there is no spare one to prepare, and every change goes into the running system. `sudo recmcp allow change` is the level for that")));
    }
    can_work().map_err(wrong)?;
    root_alone(Path::new(GRANTS)).map_err(wrong)?;
    fs::create_dir_all(GRANTS).with_context(|| format!("could not make {GRANTS}"))?;
    // A rule without a password for a program that others can replace would
    // give them everything.
    let path = root_alone(program).map_err(|why| {
        wrong(format!(
            "the agent would start this recmcp as root, and {why}"
        ))
    })?;
    let path = path
        .to_str()
        .filter(|path| {
            path.bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"/._-".contains(&byte))
        })
        .ok_or_else(|| {
            wrong(format!(
                "a {} rule cannot name {}",
                host::admin().name(),
                path.display()
            ))
        })?;
    // For each rule: what reads it, what says whether it understands it, and
    // its folder. All are looked at before anything is written.
    let mut checked = Vec::new();
    for admin in counting() {
        let doas = admin == Admin::Doas;
        let reader = ops::tool(admin.name());
        let checker = if doas {
            reader.clone()
        } else {
            ops::tool("visudo")
        };
        for needed in [&checker, &reader] {
            if !Path::new(needed).exists() {
                return Err(wrong(format!(
                    "{needed} is not here, and without it the rule for the helper could not be checked"
                )));
            }
        }
        let (rules, _) = rules(admin);
        let folder = root_alone(Path::new(rules)).map_err(wrong)?;
        // That of doas is made where it is not there yet.
        if !folder.is_dir() && (!doas || folder.exists()) {
            return Err(wrong(format!("there is no {rules} for the rule")));
        }
        checked.push((admin, checker, folder));
    }
    for (admin, _, folder) in &checked {
        if *admin == Admin::Doas && !folder.exists() {
            DirBuilder::new()
                .mode(0o750)
                .create(folder)
                .with_context(|| format!("could not make {}", rules(*admin).0))?;
        }
    }

    let Grant { uid, name, .. } = grant;
    let write_rule = |admin: Admin, checker: &str| {
        let doas = admin == Admin::Doas;
        let with = admin.name();
        let rule = if doas {
            // The last rule that fits decides. Without `keepenv` and `setenv`
            // the account names no variable for this one, and doas has nothing
            // to do with another command or another argument.
            format!("permit nopass {name} as root cmd {path} args {HELPER}\n")
        } else {
            // NOSETENV: whatever the other rules say, the account names no
            // variable for this one.
            format!("{name} ALL=(root) NOPASSWD: NOSETENV: {path} {HELPER}\n")
        };
        let rule = format!(
            "# Written by `recmcp allow`, and removed by `recmcp allow none`.\n\
             # What the helper does for {name} is in {}.\n\
             {rule}",
            grant_file(*uid).display()
        );
        // One rule that doas does not understand, and it does nothing for
        // anybody.
        write_whole(&rule_file(admin, *uid), rule.as_bytes(), 0o440, |new| {
            let checked = Command::new(checker)
                .args(if doas { &["-C"][..] } else { &["-c", "-f"] })
                .arg(new)
                .env_clear()
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .output()
                .with_context(|| format!("{checker} could not check the {with} rule"))?;
            if !checked.status.success() {
                bail!(
                    "{checker} does not accept the {with} rule: {}",
                    String::from_utf8_lossy(&checked.stderr).trim()
                );
            }
            Ok(())
        })
    };
    let done = checked
        .iter()
        .try_for_each(|(admin, checker, _)| write_rule(*admin, checker))
        .and_then(|()| {
            let text = serde_json::to_string_pretty(grant)? + "\n";
            write_whole(&grant_file(*uid), text.as_bytes(), 0o644, |_| Ok(()))
        });
    if let Err(error) = done {
        // Neither the half of this one nor an older one that nobody asked for.
        let _ = remove(*uid, "taken back, because a new one could not be written");
        let _ = on_disk();
        return Err(error.context("Nothing was allowed"));
    }
    let until = grant.until.map_or("until removed".to_string(), |until| {
        format!("until {}", moment(until))
    });
    note(
        *uid,
        &format!("grant given, level {}, {until}", grant.level),
    );
    Ok(())
}

/// A file that has its name only once it is whole, on the disk, and what
/// `check` says it should be. Until then its name ends in `.new`: sudo reads no
/// rule from a file with a dot in its name, and doas none without `.conf`.
pub(crate) fn write_whole(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    check: impl Fn(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    let new = PathBuf::from(new);
    let _ = fs::remove_file(&new);
    let written = (|| {
        // `create_new` follows no link.
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&new)?;
        file.write_all(bytes)?;
        file.set_permissions(Permissions::from_mode(mode))?;
        file.sync_all()?;
        check(&new)?;
        fs::rename(&new, path)?;
        sync_folder(path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written.with_context(|| format!("could not write {}", path.display()))
}

fn sync_folder(path: &Path) -> anyhow::Result<()> {
    if let Some(folder) = path.parent() {
        File::open(folder)?.sync_all()?;
    }
    Ok(())
}

/// Take a grant back: the grant first, which ends it, then each rule, whatever
/// came of the ones before. It counts at once; [`on_disk`] is for after a power cut.
/// Whether there was anything.
fn remove(uid: u32, why: &str) -> anyhow::Result<bool> {
    let gone = |path: &Path| match fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("could not remove {}", path.display())),
    };
    let grant = gone(&grant_file(uid));
    let rules: Vec<_> = kept()
        .iter()
        .map(|&admin| gone(&rule_file(admin, uid)))
        .collect();
    let grant = grant?;
    if grant {
        note(uid, &format!("grant {why}"));
    }
    rules
        .into_iter()
        .try_fold(grant, |any, rule| Ok(rule? || any))
}

/// Wait until what was removed is gone from the disk too, which can take a
/// minute on a busy one.
fn on_disk() -> anyhow::Result<()> {
    let sync = |folder: &str| -> anyhow::Result<()> {
        match File::open(folder) {
            Ok(folder) => folder.sync_all()?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("could not open {folder}")),
        }
        Ok(())
    };
    // Each one is tried, whatever came of the others.
    let synced: Vec<_> = std::iter::once(GRANTS)
        .chain(kept().iter().map(|&admin| rules(admin).0))
        .map(sync)
        .collect();
    synced.into_iter().collect()
}

/// The account numbers that have a grant or a rule. Only root sees the rules.
fn numbers() -> BTreeSet<u32> {
    let mut all: BTreeSet<u32> = fs::read_dir(GRANTS)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            name.to_str()?.strip_suffix(".json")?.parse().ok()
        })
        .collect();
    for &admin in kept() {
        let (folder, ending) = rules(admin);
        let named = fs::read_dir(folder).into_iter().flatten().flatten();
        all.extend(named.filter_map(|entry| {
            let name = entry.file_name();
            let number = name.to_str()?.strip_prefix("recmcp-")?;
            number.strip_suffix(ending)?.parse::<u32>().ok()
        }));
    }
    all
}

/// Clear away what gives nothing any more: a grant whose time is over or that
/// does not count, and a rule without its grant.
fn tidy() {
    for uid in numbers() {
        let why = match find(uid) {
            Found::Valid(_) => continue,
            Found::Nothing => "it had a rule and no grant".to_string(),
            Found::Odd(why) => why,
            Found::Ended(grant) => {
                format!("it ended on {}", moment(grant.until.unwrap_or_default()))
            }
        };
        match remove(uid, &format!("cleared away: {why}")) {
            Ok(_) => eprintln!(
                "Cleared away what was left for {}: {why}.",
                account_name(uid)
            ),
            Err(error) => eprintln!("{error:#}"),
        }
    }
}

fn account_name(uid: u32) -> String {
    user_info(uid).map_or(format!("the account number {uid}"), |info| {
        format!("`{}`", info.name)
    })
}

fn list(as_json: bool) -> anyhow::Result<()> {
    if euid() == 0 {
        as_root()?;
        match one_at_a_time() {
            Ok(_one) => tidy(),
            Err(error) => eprintln!("{error:#}."),
        }
    }
    let found: Vec<(u32, Found)> = numbers().into_iter().map(|uid| (uid, find(uid))).collect();
    if as_json {
        let grants: Vec<_> = found
            .iter()
            .map(|(uid, found)| match found {
                Found::Valid(grant) => json!({"uid": uid, "valid": true, "grant": grant}),
                Found::Ended(grant) => {
                    json!({"uid": uid, "valid": false, "grant": grant, "problem": "its time is over"})
                }
                Found::Odd(why) => json!({"uid": uid, "valid": false, "problem": why}),
                Found::Nothing => json!({"uid": uid, "valid": false, "problem": "there is no grant"}),
            })
            .collect();
        println!("{}", json!({"schema_version": SCHEMA, "grants": grants}));
        return Ok(());
    }
    if found.is_empty() {
        println!("{}", naming_this(match least() {
            Level::Prepare => "No agent may change this system. `sudo recmcp allow prepare` lets the agent of your account fill the spare root, and `sudo recmcp allow change` change the running system too, each for 8 hours.",
            _ => "No agent may change this system. `sudo recmcp allow change` lets the agent of your account change it, for 8 hours.",
        }));
    }
    for (uid, found) in found {
        match found {
            Found::Valid(grant) => explain(&grant),
            other => {
                if let Err(why) = other.valid(least()) {
                    println!("{}: {why}", account_name(uid));
                }
            }
        }
    }
    Ok(())
}

/// What a grant means, for the person who gave it.
fn explain(grant: &Grant) {
    let name = &grant.name;
    let until = match grant.until {
        Some(until) => format!("until {}", moment(until)),
        None => "until you take it back".to_string(),
    };
    let what = match (grant.level, roots()) {
        (Level::Change, Ok(Roots::One)) => format!(
            "The agent of `{name}` may change this system, {until}.

It asks you in the chat before each of these:
- install, update and remove software for everyone, in the running system
- start, stop, restart, enable and disable services
- open and close ports of the firewall
- restart the computer

This installation has one root, so there is no other one to go back to. At worst the
running system stops doing its work."
        ),
        (Level::Change, _) => format!(
            "The agent of `{name}` may change this system, {until}.

It asks you in the chat before each of these:
- start the spare root at the next start, or keep the running one
- set a file in /etc back to what the system ships, at the next start
- start, stop, restart, enable and disable services
- open and close ports of the firewall
- restart the computer

It can do this without asking you:
- copy the running system to the spare root
- install a release there, which starts once at the next boot
- install, update and remove software for everyone there

At worst the running system stops doing its work. Software installed in the spare root
can add accounts of its own to /etc and first files of its own to /var, and both roots
share those."
        ),
        _ => format!(
            "The agent of `{name}` may prepare the spare root of this system, {until}.

It can do this without asking you:
- copy the running system to the spare root
- install a release there, which starts once at the next boot
- install, update and remove software for everyone there

The running system keeps running as it is. At worst the spare root has to be copied
again. What that does not undo: software installed there can add accounts of its own to
/etc and first files of its own to /var, and both roots share those."
        ),
    };
    let same = if grant.level == Level::Change {
        "The question comes from the chat, and this grant does not depend on it: every program
that runs as `NAME` can do all of this without a question, not only the agent."
    } else {
        "Every program that runs as `NAME` can do the same, not only the agent."
    }
    .replace("NAME", name);
    println!(
        "{what}\n{same}\n\nTo take it back: {}",
        this_as_admin(&format!("allow none --account {name}"))
    );
}

/// A time as a person here reads it.
pub(crate) fn moment(seconds: u64) -> String {
    clock(seconds, c"%Y-%m-%d at %H:%M %Z")
}

/// `2026-12-24 02:42:23 +0100`.
fn with_zone(seconds: u64) -> String {
    clock(seconds, c"%Y-%m-%d %H:%M:%S %z")
}

fn clock(seconds: u64, form: &std::ffi::CStr) -> String {
    let mut text = [0u8; 64];
    let length = unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&(seconds as _), &mut parts).is_null() {
            return format!("second {seconds}");
        }
        libc::strftime(text.as_mut_ptr().cast(), text.len(), form.as_ptr(), &parts)
    };
    String::from_utf8_lossy(&text[..length]).into_owned()
}
