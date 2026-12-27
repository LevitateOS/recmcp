//! Root's helper: the only way from an agent to a change of the system, and
//! what holds it to its grant. Behind the feature `system`.
//!
//! `recmcp root-helper` ([`main`]) is started by `sudo -n`, or `doas -n` where
//! OpenRC runs the system (there `sudo -n` too, for an agent in a mark of
//! recagent's: [`host::starter`]), for an account that has a grant
//! ([`crate::grant`]). It takes one request, a JSON line on standard input, gives one answer, a JSON line on standard output, and ends:
//!
//! ```text
//! {"op":"recab.copy","args":{},"by":"agent"}                  {"ok":{"run":"r-1765843200-0a1b2c3d"}}
//! {"op":"recab.keep","args":{},"by":"agent"}                   {"ok":{"booted":"b", …}}
//! {"stop":"r-1765843200-0a1b2c3d"}                            {"ok":{}}
//!                                                             {"failure":{"kind":"needs-admin","text":"…"}}
//! ```
//!
//! Whoever sends the request may be anybody who runs as that account, with any
//! input, environment, limits and timing, and as often as they like. So nothing
//! here trusts the server that usually asks: the account is sudo's word, the
//! operation is one of [`TABLE`], and the command line is made here from
//! checked arguments. `by` and `confirmed_by` are what the caller says; they
//! are kept with the run and decide nothing.
//!
//! What sudo starts is also still in the caller's hands: in their session,
//! where they can stop it or end it, with their scheduling. So it decides
//! nothing. It learns the account from sudo and passes the whole request on to
//! `recmcp root-helper UID`: on systemd in a unit of the system manager, on
//! OpenRC in a process that first gets out of the caller's reach
//! ([`crate::apart`]). Grant, lock, checks and the change itself are all there,
//! and nothing there waits for the caller. The rule of an account does not let
//! it start that one: it allows `root-helper` with no number after it.
//!
//! A change is a run, which goes on by itself, or a command that has ended when
//! the answer comes ([`Prepared::Read`] that changes something). Both take the
//! same way: the grant, the one lock, the checks, the grant again, the line in
//! the log. A command for a service (`systemctl`, or one of OpenRC's) may go on
//! after the answer ([`ops::Read::lasting`]): then this process stays until it
//! has ended, and keeps the lock. What an operation may be asked for beyond its arguments, such as
//! which services, is in [`limits`].
//!
//! [`read`], [`may`], `start`, `change` and `stop` are the other side: what the
//! server does to ask the helper.

use crate::account::{euid, USUAL_PATH};
use crate::apart;
use crate::ask::Allowed;
use crate::grant::{self, note, root_alone, Grant, Level, Roots, HELPER};
use crate::host::{self, as_admin, Admin, Init};
use crate::limits;
use crate::ops::{self, bad_request, failed, Context, Op, Prepared};
use crate::run::{self, Beginner, Whose};
use crate::wire::{By, Failure, FailureKind, NewRun};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

/// What the helper does, and nothing else: the operation, the level it takes on
/// an installation with two roots and on one with one (none: it is not done
/// there), and the arguments it may have. One that is added to a set of
/// operations is not here until somebody puts it here. `place` is always
/// `everyone`.
///
/// Not here on purpose: `recab.settings-restore`, which brings back a whole
/// `/etc` with the passwords, accounts and sudo rules it had, `unchecked`
/// of `recab.boot-other`, which starts a root that recab found broken,
/// `recab passphrase`, which takes the disks' secrets and shows a new recovery
/// key (an agent never does it), and
/// `recboot refresh`, which writes the EFI system partition and the firmware.
/// Nor is the argument in [`THEIRS`]: it can leave a computer that does not
/// start, and the password in a terminal is the only yes the helper could trust.
const TABLE: &[Row] = &[
    ("recab.status", PREPARE, None, &[]),
    ("recab.changes", PREPARE, None, &[]),
    ("recab.copy-plan", PREPARE, None, &[]),
    ("recboot.status", PREPARE, CHANGE, &[]),
    ("recab.copy", PREPARE, None, &["take_a", "take_b", "fresh"]),
    (
        "recab.update",
        PREPARE,
        None,
        &["reinstall", "take_a", "take_b", "fresh"],
    ),
    ("release.apply", None, CHANGE, &["reinstall"]),
    ("recab.boot-other", CHANGE, None, &["cancel", "older"]),
    ("recab.keep", CHANGE, None, &[]),
    ("recab.settings-reset", CHANGE, None, &["path"]),
    ("recipe.install", PREPARE, CHANGE, &["place", "name"]),
    ("recipe.update", PREPARE, CHANGE, &["place", "names"]),
    ("recipe.remove", PREPARE, CHANGE, &["place", "name"]),
    ("recipe.recover", PREPARE, CHANGE, &[]),
    (
        "recipe.source-add",
        CHANGE,
        CHANGE,
        &["place", "address", "branch", "folder"],
    ),
    ("recipe.source-remove", CHANGE, CHANGE, &["place", "name"]),
    ("recipe.refresh", CHANGE, CHANGE, &["place", "source"]),
    ("recipe.cleanup", PREPARE, CHANGE, &["place", "what"]),
    ("recipe.cleanup-logs", PREPARE, CHANGE, &["place"]),
    ("services.do", CHANGE, CHANGE, &["action", "unit"]),
    ("firewall.read", CHANGE, CHANGE, &[]),
    ("firewall.check", CHANGE, CHANGE, &["port", "from"]),
    (
        "firewall.change",
        CHANGE,
        CHANGE,
        &["action", "port", "from", "why"],
    ),
    ("recipes.put", CHANGE, CHANGE, &["name", "text"]),
    ("system.restart", CHANGE, CHANGE, &[]),
];
/// The arguments of operations of [`TABLE`] that only the person uses, with
/// sudo in a terminal. No grant covers them.
const THEIRS: &[&str] = &["allow_no_unlock"];
pub(crate) type Row = (
    &'static str,
    Option<Level>,
    Option<Level>,
    &'static [&'static str],
);
const PREPARE: Option<Level> = Some(Level::Prepare);
const CHANGE: Option<Level> = Some(Level::Change);
/// Where the rows of [`TABLE`] are.
const SETS: &[&[Op]] = &[
    ops::recab::OPS,
    ops::recipe::OPS,
    ops::recipe::OWN_SOURCES,
    ops::system::OPS,
    ops::system::PUT_RECIPE,
    ops::firewalld::OPS,
];

/// The longest request, and how long it may take to come.
const LONGEST: usize = 64 * 1024;
const PATIENCE: Duration = Duration::from_secs(5);
/// How many seconds a process may spend on whoever asked: until it has the whole
/// request, and then until its answer is read.
const TALKING: u32 = 10;
/// How many seconds the unit has until its answer, a whole read included, and
/// how many the process that waits for it.
const ANSWERING: u32 = 90;
const WAITING: u32 = 100;
/// The same two for the reads of both roots in full, which have
/// [`ops::UPSTREAM_LIMIT`], and for a change of the firewall, which has as long
/// and a save of the settings before it.
const COMPARING: u32 = 330;
const WAITING_FOR_COMPARING: u32 = 340;
/// How long recab may take to save the settings before a change. With the
/// change after it (`READ_LIMIT`), it has to fit in [`ANSWERING`].
const SAVING: Duration = Duration::from_secs(25);

/// Held by a change of the helper from before it starts until it ends.
const ONE_CHANGE: &str = "/run/recmcp.lock";
/// When the last change of the settings in /etc was made through the helper:
/// the file's time of change. In /run, so a restart starts anew.
const SETTINGS_CHANGED: &str = "/run/recmcp.settings-changed";
/// Changes of the settings closer together than this share one save point.
const ONE_STRETCH: Duration = Duration::from_secs(3600);
/// Where recab keeps the spare root mounted.
const SPARE: &str = "/run/recab/other";
/// The system's recipes, sources and records.
pub(crate) const STORE: &str = "/var/lib/recipe";

/// Recipe's record of what is installed for everyone, in the root it is in.
pub(crate) const RECEIPT: &str = "usr/lib/recipe/system.json";

/// What the helper is asked.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Request {
    Do(Do),
    Stop(Stop),
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Do {
    pub op: String,
    #[serde(default)]
    pub args: Value,
    pub by: By,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_by: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {
    stop: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Answer {
    Ok(Value),
    Failure(Failure),
}

fn refused(text: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Refused, text)
}

/// The row of an operation with these arguments, and the level it takes here.
/// Both sides ask: the server to say it before anybody is asked, the helper
/// because nobody may have.
fn row(name: &str, args: &Value) -> Result<(&'static Op, Level), Failure> {
    // One firewall is here: recfirewall, or else firewalld.
    let other = ops::firewalld::instead();
    let found = TABLE
        .iter()
        .filter(|row| !(other && row.0.starts_with("firewall.")))
        .chain(other.then_some(ops::firewalld::ROWS).into_iter().flatten())
        .find(|row| row.0 == name);
    let op = SETS
        .iter()
        .flat_map(|set| set.iter())
        .find(|op| op.name == name);
    let (Some((_, two, one, arguments)), Some(op)) = (found, op) else {
        return Err(Failure::new(
            FailureKind::NeedsAdmin,
            format!("Nothing was changed: no grant of this recmcp covers `{}`. The person can do it, with {} in a terminal or in the web console.", shown(name), host::admin().name()),
        ));
    };
    let needed = match grant::roots().map_err(|why| refused(format!("Nothing was changed: {why}.")))? {
        Roots::Two => *two,
        Roots::One => *one,
    }
    .ok_or_else(|| {
        let (has, for_those) = match grant::roots() {
            Ok(Roots::Two) => ("two roots", "one"),
            _ => ("one root", "two"),
        };
        refused(format!(
            "Nothing was changed: this computer has {has}, and `{name}` is for those with {for_those}.{}",
            match name {
                "recab.update" => " `prepare_root` with `what` `update` installs the newest release into the running system.",
                "recab.copy" => " `install`, `update` and `remove` with `for` `everyone` change the running system.",
                "release.apply" => " `prepare_root` with `what` `update` installs the newest release into the spare root.",
                _ => "",
            }
        ))
    })?;
    let none = Map::new();
    let given = match args {
        Value::Null => &none,
        Value::Object(given) => given,
        _ => return Err(bad_request("the arguments must be one JSON object")),
    };
    for key in given.keys() {
        if !arguments.contains(&key.as_str()) {
            let known = op.arguments.iter().any(|argument| argument.name == key);
            if known && THEIRS.contains(&key.as_str()) {
                return Err(refused(format!(
                    "Nothing was changed: no grant covers `{key}`. The person does this themselves, in a terminal: `{}`.",
                    crate::ask::in_terminal(name, args)
                )));
            }
            return Err(bad_request(format!(
                "`{name}` takes no argument `{}` here.",
                shown(key)
            )));
        }
    }
    if arguments.contains(&"place")
        && given.get("place").and_then(Value::as_str) != Some("everyone")
    {
        return Err(bad_request(format!(
            "`{name}` is done here only with `place` `everyone`. The account's own software needs no root."
        )));
    }
    Ok((op, needed))
}

/// What somebody sent, short enough to repeat.
fn shown(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .take(64)
        .collect()
}

// ------------------------------------------------------------------ the helper

/// `recmcp root-helper`, which sudo or doas starts, and with the number of the
/// account what that starts apart from the caller.
pub fn main(account: Option<u32>) -> anyhow::Result<()> {
    let mut after = None;
    let line = match account {
        None => pass_on(),
        Some(_) => apart().and_then(|()| answer(account)).and_then(|done| {
            after = done.after;
            Ok(Answer::Ok(done.value?).line())
        }),
    }
    .unwrap_or_else(|failure| Answer::Failure(failure).line());
    let tell = || {
        let mut stdout = io::stdout().lock();
        stdout.write_all(&line)?;
        stdout.flush()
    };
    // Whoever asked may be gone: the lock is held all the same.
    if let Some(After::Wait(wait)) = after {
        unsafe { libc::alarm(0) };
        let _ = tell();
        wait.finish();
        return Ok(());
    }
    at_most(TALKING);
    tell()?;
    if let Some(After::Restart(restart)) = after {
        at_most(ANSWERING);
        restart.go();
    }
    Ok(())
}

/// Out of the caller's reach, before anything is read. On systemd the unit is.
fn apart() -> Result<(), Failure> {
    if host::init() == Init::Systemd {
        return Ok(());
    }
    apart::settle().map_err(|why| {
        refused(format!("Nothing was changed: {why}. An agent that was started without this, in an ordinary session, can ask again. The person can also do it with {} in a terminal.", host::admin().name()))
    })
}

/// What came of a request: the answer, and what is done once it is out.
struct Done {
    value: Result<Value, Failure>,
    after: Option<After>,
}

enum After {
    Restart(Restart),
    Wait(Wait),
}

impl From<Value> for Done {
    fn from(value: Value) -> Self {
        Done {
            value: Ok(value),
            after: None,
        }
    }
}

/// A restart that was allowed. It ends whoever waits for the answer, so the
/// answer goes first. Until then nobody else begins a change.
struct Restart {
    read: ops::Read,
    asked: Do,
    uid: u32,
    _locks: (File, (Option<File>, File)),
}

/// A command that goes on although its answer was due. Until it has ended
/// nobody begins another change.
struct Wait {
    going: ops::Going,
    uid: u32,
    name: &'static str,
    lock: File,
}

impl Wait {
    /// Say in the file of the lock what holds it, for whoever finds it taken.
    fn say(&mut self) {
        let since = grant::moment(run::unix_secs());
        let _ = write!(
            self.lock,
            "`{}`, not ended yet on {since}",
            self.going.command()
        );
    }

    fn finish(mut self) {
        match self.going.wait() {
            Ok(_) => note(
                self.uid,
                &format!("{} ended well: `{}`", self.name, self.going.command()),
            ),
            Err(failure) => went_wrong(self.uid, self.name, &failure),
        }
        let _ = self.lock.set_len(0);
    }
}

impl Restart {
    fn go(self) {
        std::thread::sleep(limits::BEFORE_RESTART);
        // The person may have taken the grant back, and something may have
        // begun that asks nobody for the lock.
        let name = &self.asked.op;
        let done = covered(self.uid, name, &self.asked.args)
            .and_then(|_| limits::restart())
            .and_then(|()| self.read.carry_out_unasked());
        if let Err(failure) = done {
            went_wrong(self.uid, name, &failure);
        }
    }
}

impl Answer {
    fn line(&self) -> Vec<u8> {
        let mut line = serde_json::to_vec(self).unwrap_or_default();
        line.push(b'\n');
        line
    }
}

/// End this process after so many seconds, whatever it is doing then. One that
/// was stopped ends when it goes on.
fn at_most(seconds: u32) {
    unsafe {
        let mut alarm: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut alarm);
        libc::sigaddset(&mut alarm, libc::SIGALRM);
        // Whoever started this may have had it ignored or held.
        libc::signal(libc::SIGALRM, libc::SIG_DFL);
        libc::sigprocmask(libc::SIG_UNBLOCK, &alarm, std::ptr::null_mut());
        libc::alarm(seconds);
    }
}

/// The account that asks. Sudo or doas says it in a variable
/// ([`grant::who_used`]); to what they start for it, it is `named`.
fn who_asks(named: Option<u32>) -> Result<u32, Failure> {
    let (mut real, mut effective, mut saved) = (1, 1, 1);
    let read = unsafe { libc::getresuid(&mut real, &mut effective, &mut saved) };
    let uid = named
        .or_else(|| match host::admin() {
            Admin::Sudo => match grant::who_used()? {
                grant::User::Number(uid) => Some(uid),
                grant::User::Name(_) => None,
            },
            Admin::Doas => grant::account_of(None).ok().map(|(uid, _)| uid),
        })
        .filter(|uid| *uid != 0);
    match uid {
        Some(uid) if read == 0 && [real, effective, saved] == [0; 3] => Ok(uid),
        _ => Err(refused(format!(
            "This is the part of recmcp that runs as root for an agent. recmcp starts it itself, as `{} -n {} {HELPER}`, for an account that has a grant: `{}`.",
            host::admin().name(),
            crate::program().display(),
            grant::this_as_admin("allow")
        ))),
    }
}

/// Have the request carried out in a unit of the system manager, and give its
/// answer. The unit gets nothing of this process but the account's number and
/// the request, and goes on whatever becomes of this process.
fn pass_on() -> Result<Vec<u8>, Failure> {
    // `poll` calls a terminal ready that then lets a read wait for ever.
    at_most(TALKING);
    let openrc = host::init() == Init::Openrc;
    if openrc {
        // Else the caller's limits could keep even the next steps from working.
        apart::loosen();
    }
    let uid = who_asks(None)?;
    grant::can_work().map_err(|why| refused(format!("Nothing was changed: {why}.")))?;
    let mut request = hear()?;
    at_most(if takes_long(&request) {
        WAITING_FOR_COMPARING
    } else {
        WAITING
    });
    request.push(b'\n');
    if openrc {
        return pass_on_apart(uid, &request);
    }
    let command = [
        ops::tool("systemd-run"),
        "--quiet".to_string(),
        "--pipe".to_string(),
        // Nothing stays of a unit that failed.
        "--collect".to_string(),
        // The unit lasts as long as the run, and not as the process that
        // answers.
        "--property=ExitType=cgroup".to_string(),
        // A program that takes too much memory fails alone, and the run says so.
        "--property=OOMPolicy=continue".to_string(),
        "--setenv=HOME=/root".to_string(),
        "--setenv=LC_ALL=C.UTF-8".to_string(),
        crate::program().display().to_string(),
        HELPER.to_string(),
        uid.to_string(),
    ];
    let not = |why: String| failed(why).with_command(&command);
    let mut unit = Command::new(&command[0])
        .args(&command[1..])
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            not(format!(
                "Nothing was changed: systemd-run could not start: {error}"
            ))
        })?;
    if let Some(mut input) = unit.stdin.take() {
        let _ = input.write_all(&request);
    }
    let mut line = Vec::new();
    if let Some(output) = unit.stdout.take() {
        let _ = BufReader::new(output).read_until(b'\n', &mut line);
    }
    if line.ends_with(b"\n") {
        // It would wait for the end of the run. The unit does not need it.
        let _ = unit.kill();
        let _ = unit.wait();
        return Ok(line);
    }
    let mut said = String::new();
    if let Some(errors) = unit.stderr.take() {
        let _ = errors.take(LONGEST as u64).read_to_string(&mut said);
    }
    let _ = unit.wait();
    Err(not(format!(
        "The system manager gave no answer. It said: {}\nWhat was asked for may have started: look at the list of runs before you ask again.",
        ops::tail(&said).unwrap_or_else(|| "nothing".to_string())
    )))
}

/// The same where no system manager does it. What starts here has a session of
/// its own before it is this program, and none of this environment; the rest it
/// leaves behind itself, before it reads the request. It is not waited for, and
/// needs nobody to read its answer.
fn pass_on_apart(uid: u32, request: &[u8]) -> Result<Vec<u8>, Failure> {
    let program = crate::program();
    let mut command = Command::new(program);
    command
        .args([HELPER, &uid.to_string()])
        .env_clear()
        .envs([
            ("HOME", "/root"),
            ("LC_ALL", "C.UTF-8"),
            ("PATH", USUAL_PATH),
        ])
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    unsafe {
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    let mut helper = command.spawn().map_err(|error| {
        failed(format!(
            "Nothing was changed: {} could not start: {error}",
            program.display()
        ))
    })?;
    if let Some(mut input) = helper.stdin.take() {
        let _ = input.write_all(request);
    }
    let mut line = Vec::new();
    if let Some(output) = helper.stdout.take() {
        let _ = BufReader::new(output).read_until(b'\n', &mut line);
    }
    if line.ends_with(b"\n") {
        return Ok(line);
    }
    Err(failed("The helper ended without an answer. What was asked for may have started: look at the list of runs before you ask again."))
}

/// Whether the request is one of the reads of both roots in full.
fn takes_long(request: &[u8]) -> bool {
    matches!(
        serde_json::from_slice(request),
        // recfirewall has its own waits, longer than [`ANSWERING`].
        Ok(Request::Do(Do { op, .. })) if op == "recab.changes" || op == "recab.copy-plan" || op == "firewall.change"
    )
}

/// What the unit does.
fn answer(account: Option<u32>) -> Result<Done, Failure> {
    at_most(ANSWERING);
    let uid = who_asks(account)?;
    let heard = hear()?;
    if takes_long(&heard) {
        at_most(COMPARING);
    }
    let request = serde_json::from_slice(&heard).map_err(|_| {
        bad_request(
            "The request is not one JSON line of the form {\"op\": NAME, \"args\": {…}, \"by\": \"agent\" or \"page\", \"confirmed_by\": \"person\" or \"host\"} or {\"stop\": RUN}.",
        )
    })?;
    match request {
        Request::Stop(Stop { stop }) => stop_own(&stop, uid).map(Done::from),
        Request::Do(asked) => carry_out(asked, uid),
    }
}

fn grant_of(uid: u32, needed: Level) -> Result<Grant, Failure> {
    let no = |why: String| {
        Failure::new(
            FailureKind::NeedsAdmin,
            format!("Nothing was changed. {why}"),
        )
    };
    let grant = grant::find(uid).valid(needed).map_err(no)?;
    if grant.level < needed {
        return Err(no(format!(
            "This needs a grant of the level `{needed}`, and this account's is `{}`. {}",
            grant.level,
            needed.way_on()
        )));
    }
    Ok(grant)
}

/// The grant as it is at this moment, where it covers this. That it does not is
/// written down.
fn covered(uid: u32, name: &str, args: &Value) -> Result<(&'static Op, Grant), Failure> {
    row(name, args)
        .and_then(|(op, needed)| Ok((op, grant_of(uid, needed)?)))
        .inspect_err(|failure| {
            if failure.kind == FailureKind::NeedsAdmin {
                refusal(uid, name, args);
            } else if THEIRS.iter().any(|key| args.get(key).is_some()) {
                note(
                    uid,
                    &format!("{} refused, with {args}: {}", shown(name), failure.text),
                );
            }
        })
}

fn refusal(uid: u32, name: &str, args: &Value) {
    note(
        uid,
        &format!("{} refused for lack of a grant, with {args}", shown(name)),
    );
}

/// The one request: a line of a limited length, in a limited time.
fn hear() -> Result<Vec<u8>, Failure> {
    let until = Instant::now() + PATIENCE;
    let mut said = Vec::new();
    loop {
        let left = until.saturating_duration_since(Instant::now());
        let mut input = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut part = [0u8; 4096];
        let read = unsafe {
            if libc::poll(&mut input, 1, left.as_millis() as i32) == 0 {
                return Err(bad_request(format!(
                    "The helper waited {} seconds for its request, and no whole line came.",
                    PATIENCE.as_secs()
                )));
            }
            libc::read(0, part.as_mut_ptr().cast(), part.len())
        };
        if read < 0 {
            match io::Error::last_os_error().kind() {
                io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock => continue,
                _ => return Err(bad_request("The helper could not read its request.")),
            }
        }
        let part = &part[..read as usize];
        let end = part.iter().position(|byte| *byte == b'\n');
        said.extend_from_slice(&part[..end.unwrap_or(part.len())]);
        if said.len() > LONGEST {
            return Err(bad_request(format!(
                "The request is longer than {} KiB.",
                LONGEST / 1024
            )));
        }
        if end.is_some() || part.is_empty() {
            return Ok(said);
        }
    }
}

fn carry_out(asked: Do, uid: u32) -> Result<Done, Failure> {
    let (op, _) = covered(uid, &asked.op, &asked.args)?;
    if asked.by == By::Browser
        || !matches!(
            asked.confirmed_by.as_deref(),
            None | Some("person" | "host")
        )
    {
        return Err(bad_request(
            "`by` is `agent` or `page`, and `confirmed_by` is `person`, `host` or not there.",
        ));
    }
    let context = Context {
        program: "recmcp",
        dev: false,
        by: asked.by,
        store: None,
        approvals: Vec::new(),
    };
    let prepared = ops::prepare(op, &asked.args, &context)?;
    if let Prepared::Read(read) = &prepared {
        if !read.changes() {
            covered(uid, &asked.op, &asked.args)?;
            // These two wait for recab's lock, and the caller with them.
            if matches!(op.name, "recab.changes" | "recab.copy-plan") {
                limits::nobody_writes()?;
            }
            return read.read().map(Done::from);
        }
    }

    let lock = fits(op, &asked.args, &prepared, uid).inspect_err(|failure| {
        note(
            uid,
            &format!("{} refused, with {}: {}", op.name, asked.args, failure.text),
        );
    })?;
    // The checks took their time, and the grant may be gone by now.
    let (_, grant) = covered(uid, &asked.op, &asked.args)?;
    let what = |how: &str| {
        format!(
            "{} {how}, level {}, asked by {}, caller says confirmed by {}, with {}",
            op.name,
            grant.level,
            json!(asked.by).as_str().unwrap_or_default(),
            asked.confirmed_by.as_deref().unwrap_or("nobody"),
            asked.args
        )
    };
    let mut task = match prepared {
        Prepared::Run(task) => task,
        Prepared::Read(read) => {
            if op.name == "system.restart" {
                let others =
                    limits::all_rests().inspect_err(|failure| went_wrong(uid, op.name, failure))?;
                note(uid, &what("begins"));
                return Ok(Done {
                    value: Ok(json!({"restarts_in_secs": limits::BEFORE_RESTART.as_secs()})),
                    after: Some(After::Restart(Restart {
                        read,
                        uid,
                        asked,
                        _locks: (lock, others),
                    })),
                });
            }
            if changes_settings(op.name, &asked.args) && grant::roots() == Ok(Roots::Two) {
                let ran = save_settings(uid, &context).inspect_err(|failure| {
                    note(
                        uid,
                        &format!("{} refused, with {}: {}", op.name, asked.args, failure.text),
                    );
                })?;
                // The save took its time, too.
                if ran {
                    covered(uid, &asked.op, &asked.args)?;
                }
            }
            // Before it begins: it may take this unit or the log along.
            note(uid, &what("begins"));
            let (value, going) = read.carry_out_and_keep();
            let Some(going) = going else {
                return value
                    .map(Done::from)
                    .inspect_err(|failure| went_wrong(uid, op.name, failure));
            };
            note(uid, &format!("{} goes on: `{}`", op.name, going.command()));
            let mut wait = Wait {
                going,
                uid,
                name: op.name,
                lock,
            };
            wait.say();
            return Ok(Done {
                value: value.map_err(|mut failure| {
                    failure.text.push_str(
                        " Until it has ended, no other change of the system can begin here.",
                    );
                    failure
                }),
                after: Some(After::Wait(wait)),
            });
        }
    };
    task.confirmed_by = asked.confirmed_by.clone();
    let started = run::detach(
        &task,
        &Beginner {
            whose: Whose {
                root: true,
                user: Some(grant.name.clone()),
                root_runs: None,
            },
            level: Some(grant.level),
        },
    );
    // The run has its own hold on it. This one ends here and not with the
    // answer, which nobody may read.
    drop(lock);
    let new = started.map_err(|error| failed(format!("The change could not start: {error:#}")))?;
    note(uid, &what(&format!("started as {}", new.run)));
    Ok(json!(new).into())
}

/// Whether this change stays in /etc after a restart. Both roots share /etc,
/// so starting the other one does not undo it.
fn changes_settings(op: &str, args: &Value) -> bool {
    match op {
        "firewall.change" => true,
        _ if ops::firewalld::changes(op) => true,
        "services.do" => matches!(args["action"].as_str(), Some("enable" | "disable")),
        _ => false,
    }
}

/// Have recab save the settings in /etc, unless a change of them was made in
/// the last [`ONE_STRETCH`]: a stretch of changes gets one save point, from
/// before the first of them. Time decides, not a session or anything else the
/// caller says, since it could say what it likes. Under the one-change lock
/// only. True when recab was run.
fn save_settings(uid: u32, context: &Context) -> Result<bool, Failure> {
    let not = |why: &str| {
        refused(format!(
            "Nothing was changed: the settings in /etc could not be saved first, because {}. The person can make this change with {} in a terminal.",
            why.trim_end_matches('.'),
            host::admin().name()
        ))
    };
    // A time in the future counts as old: the clock was set back.
    let recent = fs::symlink_metadata(SETTINGS_CHANGED)
        .and_then(|about| about.modified())
        .is_ok_and(|at| at.elapsed().is_ok_and(|since| since < ONE_STRETCH));
    let touch = || {
        grant::lock(SETTINGS_CHANGED, Duration::ZERO)
            .ok()
            .flatten()
            .map(|file| file.set_modified(SystemTime::now()))
    };
    if recent {
        // Where this fails the stretch ends early, and there is one save more.
        touch();
        return Ok(false);
    }
    let recab = ops::system::Programs::read(context).recab;
    root_alone(&recab).map_err(|why| not(&why))?;
    // recab would wait for its lock while a person's copy or update holds it.
    limits::nobody_writes().map_err(|_| not("recab or Recipe is writing just now"))?;
    let command = vec![
        recab.display().to_string(),
        "settings".to_string(),
        "save".to_string(),
        "--json".to_string(),
    ];
    let saved = ops::Read::one(ops::Single::Json(ops::Schema::Version(1)), command, SAVING)
        .carry_out_unasked()
        .map_err(|failure| not(&failure.text))?;
    // recab saves nothing where there is nothing to protect. Then the next
    // change asks again.
    if let Some(name) = saved["name"].as_str() {
        note(uid, &format!("settings in /etc saved as {name}"));
        touch();
    }
    Ok(true)
}

/// That a change was allowed, began and did not end well.
fn went_wrong(uid: u32, name: &str, failure: &Failure) {
    note(uid, &format!("{name} went wrong: {}", failure.text));
}

/// Whether the change may be made as things are now: no other one goes on, and
/// nothing it uses is anybody's but root's. The lock is held from here on.
fn fits(op: &Op, args: &Value, prepared: &Prepared, uid: u32) -> Result<File, Failure> {
    let no = |why: String| refused(format!("Nothing was changed: {why}."));
    let lock = one_change()?;
    let programs: Vec<&str> = match prepared {
        Prepared::Run(task) => task
            .command
            .first()
            .map(String::as_str)
            .into_iter()
            .collect(),
        Prepared::Read(read) => read.programs(),
    };
    // An answer of recmcp's own makes no change.
    if programs.is_empty() {
        return Err(no(format!("`{}` names no program", op.name)));
    }
    for program in programs {
        root_alone(Path::new(program)).map_err(no)?;
    }
    let roots = grant::roots().map_err(no)?;
    // Only what writes into a root needs the spare one to be there.
    if matches!(
        op.name,
        "recipe.install" | "recipe.update" | "recipe.remove" | "recipe.recover"
    ) && roots == Roots::Two
    {
        spare_root()?;
    }
    match op.name {
        // A clean copy runs no recipe. Any other copy may write the other
        // root's own programs again.
        "recab.copy" if args["fresh"].as_bool() == Some(true) => {}
        // What these touch is the system's list of sources, or what Recipe
        // fetches again. A source that is wrong must be removable, so no
        // check of the other sources goes before them.
        "recipe.source-remove" | "recipe.refresh" | "recipe.cleanup" | "recipe.cleanup-logs" => {}
        "recipe.source-add" => everyone_source(args).map_err(no)?,
        "recipe.update" => only_roots_recipes(roots, &texts(&args["names"]))?,
        // Recover may run the root's effects recipe, as an install does.
        "recipe.install" | "recipe.remove" | "recab.copy" | "recab.update"
        | "recipe.recover" | "release.apply" => only_roots_recipes(roots, &[])?,
        _ => limits::check(op.name, args, uid)?,
    }
    Ok(lock)
}

fn texts(list: &Value) -> Vec<&str> {
    list.as_array()
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// What a source for everyone must be: Recipe runs the recipes of the system's
/// sources as root, from the address or the folder, and again at every update.
/// So an address is fetched over https only, and a folder is root's alone, with
/// everything in it. Both sides ask: the tool before anybody is asked, and the
/// helper because nobody may have.
pub(crate) fn everyone_source(args: &Value) -> Result<(), String> {
    if let Some(address) = args["address"].as_str() {
        if !address.starts_with("https://") {
            return Err(format!(
                "a source for everyone is fetched over https only, and `{}` is not: root would take recipes from whoever answers there. Name the address with `https://`, or the person can add it with `{}`",
                shown(address),
                as_admin("recipe source add")
            ));
        }
    }
    if let Some(folder) = args["folder"].as_str() {
        only_roots(Path::new(folder)).map_err(|why| {
            // The way on is a copy that is root's alone, never a change of who
            // owns the person's folder. The command names the real path, and
            // only where it is plain and short: `shown` cuts at 64 characters.
            let plain = folder.len() <= 200
                && folder
                    .chars()
                    .all(|each| each.is_ascii_alphanumeric() || "/._-".contains(each));
            let name = Path::new(folder).file_name().and_then(|name| name.to_str());
            let way = match (plain, name) {
                (true, Some(name)) => format!(
                    "`{} && {}`, and then add the folder `/usr/local/share/recipes/{name}`",
                    as_admin("mkdir -p /usr/local/share/recipes"),
                    as_admin(&format!("cp -r {folder} /usr/local/share/recipes/{name}"))
                ),
                _ => format!("a `{}` of the recipes into a folder that is root's alone, such as one under /usr/local/share/recipes, and then add that folder", as_admin("cp -r")),
            };
            format!(
                "the folder {} is not root's alone, and {why}. Recipe would run its recipes as root for everyone, and installs are refused from a folder that others can write. The person's folder stays theirs: copy the recipes into a folder that is root's alone and add that. `put_recipe` puts one recipe into the system's own recipes instead. The person can copy with {way}",
                shown(folder)
            )
        })?;
    }
    Ok(())
}

/// One change at a time, for all accounts together, since there is one system
/// and one spare root. A second one is refused and does not wait: what it was asked for may
/// make no sense after the first.
fn one_change() -> Result<File, Failure> {
    let free = grant::lock(ONE_CHANGE, Duration::ZERO).map_err(|error| {
        failed(format!(
            "Nothing was changed: {ONE_CHANGE} cannot be locked: {error}"
        ))
    })?;
    if let Some(lock) = free {
        // What a helper left there that did not come to its end.
        let _ = lock.set_len(0);
        return Ok(lock);
    }
    // Of a run that goes on there is the run itself to look at.
    let held = fs::read_to_string(ONE_CHANGE).unwrap_or_default();
    let going = run::list()
        .into_iter()
        .find(|run| run.running && run.record.by_helper());
    Err(refused(match going {
        Some(run) => format!(
            "Nothing was changed: one change of the system goes on at a time, and run {} ({}, for `{}`) has not ended. Follow it to its end and then ask again, or stop it.",
            run.record.id, run.record.title, run.record.user
        ),
        None if !held.is_empty() => format!("Nothing was changed: one change of the system goes on at a time, and one has not ended: {held}. It goes on by itself, and the list of services (`system` with `part` `services`) says how it stands. Ask again when it has ended."),
        None => "Nothing was changed: one change of the system goes on at a time, and another one is just starting or ending. Ask again in a moment.".to_string(),
    }))
}

/// Stop what this account started through the helper, and no other run.
fn stop_own(id: &str, uid: u32) -> Result<Value, Failure> {
    let grant = grant_of(uid, grant::least()).inspect_err(|_| refusal(uid, "stop", &json!(id)))?;
    let record = run::valid_run_id(id)
        .then(|| run::read_record(&Path::new(run::ROOT_RUNS).join(id)))
        .flatten();
    if !record.is_some_and(|record| record.by_helper() && record.user == grant.name) {
        return Err(refused(format!(
            "Nothing was stopped: `{}` is no run that this account's agent started with root's rights. `run_status` lists the runs.",
            shown(id)
        )));
    }
    run::stop(id)?;
    note(uid, &format!("{id} stopped, level {}", grant.level));
    Ok(json!({}))
}

// -------------------------------------------------------------- what is written

/// That the spare root is where Recipe will write: mounted, and not the
/// running one. This is recab's own test for it, and only root mounts there.
fn spare_root() -> Result<(), Failure> {
    let device = |path: &str| fs::symlink_metadata(path).map(|about| (about.is_dir(), about.dev()));
    let running = device("/").map(|(_, device)| device);
    let around = device("/run/recab").map(|(_, device)| device);
    match (device(SPARE), running, around) {
        (Ok((true, spare)), Ok(running), Ok(around)) if spare != running && spare != around => Ok(()),
        _ => Err(refused(format!(
            "Nothing was changed: the spare root is not mounted at {SPARE}, so there is nowhere to install to. `recab.copy` makes it a copy of the running system again.",
        ))),
    }
}

/// That every recipe Recipe may run for this is root's alone.
///
/// Recipe runs a recipe of the system by its path, as it finds it: from a
/// source that is a folder, from its own store, again from where an earlier
/// change came from when a copy or an update puts that change into the new
/// root, and from where an installed package came from. A
/// person who once installed from their home left such a path behind, and
/// their agent can write there: what it put in would run in the next root as
/// root, or in the running one where there is no other.
fn only_roots_recipes(roots: Roots, updated: &[&str]) -> Result<(), Failure> {
    let no = |text: String| refused(format!("Nothing was changed: {text}"));
    let mut sources = BTreeMap::new();
    for folder in ["/usr/share/recipe/sources", "/var/lib/recipe/sources"] {
        let files = root_alone(Path::new(folder))
            .map(fs::read_dir)
            .map_err(|why| no(format!("{why}, and it holds the system's recipe sources.")))?;
        for file in files.into_iter().flatten().flatten() {
            let path = file.path();
            if path
                .extension()
                .is_some_and(|extension| extension == "toml")
            {
                // Recipe takes the store's file before a shipped one.
                sources.insert(file.file_name(), path);
            }
        }
    }
    let with = host::admin().name();
    for path in sources.values() {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let way = format!(
            "The person can remove that source with `{}`, or do this themselves with {with}.",
            as_admin(&format!("recipe source remove {name}"))
        );
        let file = root_alone(path).map_err(|why| no(format!("{why}. {way}")))?;
        match source(&file)
            .map_err(|why| no(format!("the recipe source {} {why}. {way}", path.display())))?
        {
            Source::Off | Source::Remote => {}
            Source::Folder(folder) => only_roots(&folder).map_err(|why| {
                no(format!(
                    "the system's recipe source `{name}` is a folder, and {why}. {way}"
                ))
            })?,
        }
    }
    only_roots(&Path::new(STORE).join("recipes")).map_err(|why| {
        no(format!("{why}, and the system's own recipes are there. The person can give that back to root, or do this themselves with {with}."))
    })?;

    /// `other-root.json`: what Recipe writes again after a copy.
    #[derive(Deserialize)]
    struct Record {
        changes: Vec<Change>,
    }
    #[derive(Deserialize)]
    struct Change {
        package: String,
        recipe: Option<PathBuf>,
        #[serde(default)]
        producer_args: Vec<String>,
    }
    let again = format!("The person can install it again from a source of the system, or do this themselves with {with}.");
    // With one root nothing is ever copied over, and Recipe keeps no such record.
    let record: Option<Record> = match roots {
        Roots::Two => roots_json(&Path::new(STORE).join("other-root.json"))
            .map_err(|why| no(format!("{why}. {again}")))?,
        Roots::One => None,
    };
    for change in record.into_iter().flat_map(|record| record.changes) {
        let package = &change.package;
        let recorded = recorded_paths(&change.producer_args).map_err(|why| {
            no(format!("Recipe would install `{package}` in the spare root again as it was installed before, and {why}. {again}"))
        })?;
        let recipe = change.recipe.as_deref().and_then(Path::parent);
        for path in recorded.into_iter().chain(recipe) {
            only_roots(path).map_err(|why| {
                no(format!("Recipe would install `{package}` in the spare root again with a path on record, and {why}. {again}"))
            })?;
        }
    }

    if updated.is_empty() {
        return Ok(());
    }
    #[derive(Deserialize)]
    struct Receipt {
        packages: BTreeMap<String, Package>,
    }
    #[derive(Deserialize)]
    struct Package {
        recipe: PathBuf,
    }
    let root = match roots {
        Roots::Two => SPARE,
        Roots::One => "/",
    };
    let receipt: Option<Receipt> =
        roots_json(&Path::new(root).join(RECEIPT)).map_err(|why| no(format!("{why}.")))?;
    let packages = receipt.map(|receipt| receipt.packages).unwrap_or_default();
    for name in updated {
        let name = name.rsplit(':').next().unwrap_or_default();
        let folder = packages
            .get(name)
            .and_then(|package| package.recipe.parent());
        if let Some(folder) = folder {
            only_roots(folder).map_err(|why| {
                no(format!(
                    "`{name}` was installed from a folder where {why}. {again}"
                ))
            })?;
        }
    }
    Ok(())
}

/// The paths in the options Recipe recorded for a change, which it runs with
/// again: those it reads from, and the file it writes its progress to. Of the
/// other options only those pass that can name neither a file nor an address;
/// a `--define` is for the recipe to read as it likes.
fn recorded_paths(options: &[String]) -> Result<Vec<&Path>, String> {
    let mut paths = Vec::new();
    let mut options = options.iter().map(String::as_str);
    while let Some(option) = options.next() {
        let value = match option {
            "--no-network" | "--any-libc" | "--any-system" | "--no-persist-state"
            | "--exact-identity" | "--machine-events" => continue,
            "--target-os"
            | "--target-arch"
            | "--jobs"
            | "--execution"
            | "--timeout-secs"
            | "--memory-mib"
            | "--storage-max-objects"
            | "--storage-max-bytes"
            | "--network-max-bytes"
            | "--recipes-path"
            | "--input"
            | "--progress-file" => options.next(),
            _ => {
                return Err(format!(
                    "that was with `{}`, which this recmcp does not repeat for an agent",
                    shown(option)
                ))
            }
        };
        let path = match (option, value) {
            (_, None) => return Err(format!("the value of its `{option}` is missing")),
            ("--recipes-path" | "--progress-file", path) => path,
            ("--input", Some(input)) => input.split_once('=').map(|(_, path)| path),
            _ => continue,
        };
        paths.push(Path::new(path.ok_or("its `--input` names no path")?));
    }
    Ok(paths)
}

/// A JSON file of root's; None where there is none.
pub(crate) fn roots_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    let path = root_alone(path)?;
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|error| format!("{} is not what this recmcp knows ({error})", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{} cannot be read ({error})", path.display())),
    }
}

enum Source {
    Off,
    Remote,
    Folder(PathBuf),
}

/// What one of Recipe's source files names. Recipe writes them, one `key =
/// value` to a line; one in any other form is refused rather than read in
/// another way than Recipe reads it.
fn source(file: &Path) -> Result<Source, String> {
    let odd = || "is written in a way this recmcp does not know".to_string();
    let text = ops::read_regular(file).map_err(|why| format!("cannot be read ({why})"))?;
    let text = String::from_utf8(text).map_err(|_| odd())?;
    let mut found = Source::Remote;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once('=').ok_or_else(odd)?;
        let quoted = || {
            value
                .trim()
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .filter(|value| !value.contains(['"', '\\']))
                .ok_or_else(odd)
        };
        match (key.trim(), value.trim()) {
            ("enabled", "false") => return Ok(Source::Off),
            ("enabled", "true") => {}
            ("branch", _) => {
                quoted()?;
            }
            // Recipe takes http:// only from this computer, where the agent
            // can answer as well as anybody.
            ("files", _) if quoted()?.starts_with("https://") => {}
            ("files", _) => {
                return Err(
                    "is fetched without https from this computer, where any account can answer"
                        .to_string(),
                )
            }
            ("path", _) => found = Source::Folder(PathBuf::from(quoted()?)),
            _ => return Err(odd()),
        }
    }
    Ok(found)
}

/// That a folder and all that is in it is root's alone, and on one of the
/// system's own file systems: a person can have a disk image of their own
/// mounted, and everything in it is whoever's they like.
pub(crate) fn only_roots(folder: &Path) -> Result<(), String> {
    let ours: Vec<u64> = ["/", "/usr", "/etc", STORE, SPARE]
        .iter()
        .filter_map(|path| mount_of(Path::new(path)))
        .collect();
    let mut most = 50_000;
    within(folder, &ours, &mut most)
}

/// The mount a path is on, as looking it up sees it, without following a last
/// link. Not its device: with two roots /etc is an overlay, where a folder has
/// the overlay's device and a file the device of the layer under it, so every
/// file in a folder of /etc would seem to be on another disk.
fn mount_of(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut about: libc::statx = unsafe { std::mem::zeroed() };
    let read = unsafe {
        libc::statx(
            libc::AT_FDCWD,
            name.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
            libc::STATX_MNT_ID,
            &mut about,
        )
    };
    (read == 0 && about.stx_mask & libc::STATX_MNT_ID != 0).then_some(about.stx_mnt_id)
}

fn within(path: &Path, ours: &[u64], most: &mut usize) -> Result<(), String> {
    let path = root_alone(path)?;
    let there = path
        .ancestors()
        .find_map(mount_of)
        .ok_or("nothing can be read")?;
    if !ours.contains(&there) {
        return Err(format!(
            "{} is on a disk that is not the system's",
            path.display()
        ));
    }
    *most = most.checked_sub(1).ok_or_else(|| {
        format!(
            "there is more at {} than can be looked through",
            path.display()
        )
    })?;
    match fs::symlink_metadata(&path) {
        Ok(about) if about.is_dir() => {}
        // A file, which was looked at on the way, or nothing yet.
        _ => return Ok(()),
    }
    for entry in fs::read_dir(&path)
        .map_err(|error| format!("{} cannot be read ({error})", path.display()))?
    {
        let entry =
            entry.map_err(|error| format!("{} cannot be read ({error})", path.display()))?;
        within(&entry.path(), ours, most)?;
    }
    Ok(())
}

// ------------------------------------------------------- the system's recipes

/// `recmcp put-recipe NAME TEXT`, which root's helper runs for `recipes.put`:
/// NAME.rhai in the system's own recipe folder, which Recipe reads as `local`
/// for everyone, root's alone and written whole or not at all. The text came
/// in the request and not as a path, so root reads no file for whoever asked.
pub fn put_recipe(name: &str, text: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    anyhow::ensure!(
        euid() == 0,
        "put-recipe writes the system's own recipes; root's helper runs it"
    );
    anyhow::ensure!(
        ops::system::is_recipe_name(name),
        "`{name}` is no name for a recipe of the system's own"
    );
    if let Some(fault) = ops::system::recipe_text_fault(text) {
        anyhow::bail!("the recipe {name} {fault}");
    }
    let folder = Path::new(STORE).join("recipes");
    match fs::create_dir(&folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
            anyhow::bail!("{} cannot be made: {error}", folder.display())
        }
        _ => {}
    }
    let folder = root_alone(&folder).map_err(anyhow::Error::msg)?;
    let new = folder.join(format!(".{name}.rhai.new"));
    let _ = fs::remove_file(&new);
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&new)?;
    file.write_all(text.as_bytes())?;
    file.set_permissions(fs::Permissions::from_mode(0o644))?;
    file.sync_all()?;
    drop(file);
    let path = folder.join(format!("{name}.rhai"));
    fs::rename(&new, &path)?;
    File::open(&folder)?.sync_all()?;
    println!("{}", json!({"put": path, "bytes": text.len()}));
    Ok(())
}

// -------------------------------------------------------- asking the helper

/// The level this takes, where the helper would do it for the account of this
/// process now, as far as can be seen from here. It looks again itself. What no
/// grant covers is said first: a new grant would not help.
pub(crate) fn may(op: &Op, args: &Value) -> Result<Level, Failure> {
    let (_, needed) = row(op.name, args)?;
    reachable(&grant_of(euid(), needed)?)?;
    Ok(needed)
}

/// That sudo starts this program for the grant there is.
fn reachable(grant: &Grant) -> Result<(), Failure> {
    match grant::other_program(grant) {
        None => Ok(()),
        Some(why) => Err(Failure::new(
            FailureKind::NeedsAdmin,
            format!("Nothing was changed. {why}"),
        )),
    }
}

/// Read with root's rights what this account may not read itself. Of the
/// reads [`TABLE`] has `recab.status`, `recab.changes` and
/// `recab.copy-plan` (they read both roots), `recboot.status` (the EFI system
/// partition may be mounted for root alone), and `firewall.read` and
/// `firewall.check`: an ordinary account cannot see the rules in force.
pub fn read(name: &'static str) -> Result<Value, Failure> {
    read_with(name, Value::Null)
}

/// [`read`] with arguments.
pub fn read_with(name: &'static str, args: Value) -> Result<Value, Failure> {
    let reads = SETS
        .iter()
        .flat_map(|set| set.iter())
        .any(|op| op.name == name && !op.changes);
    if !reads {
        return Err(bad_request(format!("`{name}` is no read.")));
    }
    ask(&Request::Do(Do {
        op: name.to_string(),
        args,
        by: By::Agent,
        confirmed_by: None,
    }))
}

/// Start a change of the system that goes on as a run. Only what `ask.rs`
/// allowed can be started. Of its task nothing goes over but what was asked: the
/// helper makes its own.
pub(crate) fn start(allowed: Allowed) -> Result<NewRun, Failure> {
    let task = allowed.into_task()?;
    let answer = ask(&Request::Do(Do {
        op: task.op,
        args: task.args,
        by: task.by,
        confirmed_by: task.confirmed_by,
    }))?;
    serde_json::from_value(answer).map_err(|_| {
        failed("The helper did not say what the run is called. The list of runs has it.")
    })
}

/// Make a change of the system that has ended when the answer comes. `ask.rs`
/// alone calls this, with what it allowed.
pub(crate) fn change(asked: Do) -> Result<Value, Failure> {
    ask(&Request::Do(asked))
}

/// Stop a run that this account's agent started through the helper.
pub(crate) fn stop(id: &str) -> Result<(), Failure> {
    ask(&Request::Stop(Stop {
        stop: id.to_string(),
    }))
    .map(|_| ())
}

fn ask(request: &Request) -> Result<Value, Failure> {
    // Without a grant there is no rule either, and sudo would only write down that
    // somebody tried.
    let grant = grant_of(euid(), grant::least())?;
    reachable(&grant)?;
    let starter = host::starter();
    let with = starter.name();
    let program = crate::program().display().to_string();
    let command = [
        ops::tool(with),
        "-n".to_string(),
        program,
        HELPER.to_string(),
    ];
    let not = |why: String| failed(why).with_command(&command);
    let mut child = Command::new(&command[0])
        .args(&command[1..])
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            not(format!(
                "Nothing was changed: {with} could not start: {error}"
            ))
        })?;
    let line = serde_json::to_string(request)
        .map_err(|error| not(format!("Nothing was changed: {error}")))?;
    // sudo may have said no and ended: then its answer says so, below.
    if let Some(mut input) = child.stdin.take() {
        let _ = input.write_all(format!("{line}\n").as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|error| not(format!("The helper's answer could not be read: {error}")))?;
    match serde_json::from_slice(&out.stdout) {
        Ok(Answer::Ok(value)) => Ok(value),
        Ok(Answer::Failure(failure)) => Err(failure),
        // As sudo and doas end when they start nothing.
        Err(_) if out.status.code() == Some(1) && out.stdout.is_empty() => Err(Failure {
            kind: FailureKind::NeedsAdmin,
            ..not(format!(
                "Nothing was changed: {with} did not start the helper. It said: {}\nThe person can write its rule anew: `{}`.{}",
                ops::tail(&String::from_utf8_lossy(&out.stderr)).unwrap_or_else(|| "nothing".to_string()),
                grant::allow_command(&grant.level.to_string()),
                if starter == Admin::Doas {
                    " If that changes nothing, a rule that comes after it asks for the password: in doas the last one that fits decides, and the files in /etc/doas.d come in the order of their names."
                } else {
                    ""
                }
            ))
        }),
        Err(_) => Err(not("The helper ended without an answer. What was asked for may have started: look at the list of runs before you ask again.".to_string())),
    }
}
