//! Root's helper: the only way from an agent to a change of the system, and
//! what holds it to its grant. Behind the feature `system`.
//!
//! `recmcp root-helper` ([`main`]) is started by `sudo -n` for an account that
//! has a grant ([`crate::grant`]). It takes one request, a JSON line on
//! standard input, gives one answer, a JSON line on standard output, and ends:
//!
//! ```text
//! {"op":"recab.copy","args":{"discard":false},"by":"agent"}   {"ok":{"run":"r-1765843200-0a1b2c3d"}}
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
//! a unit of the system manager, which is `recmcp root-helper UID`. Grant,
//! lock, checks and the change itself are all there, and nothing there waits
//! for the caller.
//!
//! [`read`], [`may`], `start` and `stop` are the other side: what the server
//! does to ask the helper.

use crate::account::euid;
use crate::ask::Allowed;
use crate::grant::{self, note, root_alone, Found, Grant, Level, HELPER};
use crate::ops::{self, bad_request, failed, Context, Op, Prepared};
use crate::run::{self, Beginner, Whose};
use crate::wire::{By, Failure, FailureKind, NewRun};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// What the helper does, and nothing else: the operation, the level it takes
/// and the arguments it may have. One that is added to a set of operations is
/// not here until somebody puts it here. `place` is always `everyone`.
const TABLE: &[(&str, Level, &[&str])] = &[
    ("recab.status", Level::Prepare, &[]),
    ("recab.copy", Level::Prepare, &["discard"]),
    ("recab.update", Level::Prepare, &["reinstall", "discard"]),
    ("recipe.install", Level::Prepare, &["place", "name"]),
    ("recipe.update", Level::Prepare, &["place", "names"]),
    ("recipe.remove", Level::Prepare, &["place", "name"]),
];
/// Where the rows of [`TABLE`] are.
const SETS: &[&[Op]] = &[ops::recab::OPS, ops::recipe::OPS];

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

/// Held by a run of the helper from before it starts until it ends.
const ONE_CHANGE: &str = "/run/recmcp.lock";
/// Where recab keeps the spare root mounted.
const SPARE: &str = "/run/recab/other";
/// The system's recipes, sources and records.
const STORE: &str = "/var/lib/recipe";

/// What the helper is asked.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Request {
    Do(Do),
    Stop(Stop),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Do {
    op: String,
    #[serde(default)]
    args: Value,
    by: By,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    confirmed_by: Option<String>,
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

/// The row of an operation with these arguments, where the helper does that
/// under this level. Both sides ask: the server to say it before anybody is
/// asked, the helper because nobody may have.
fn row(name: &str, args: &Value, level: Level) -> Result<&'static Op, Failure> {
    let found = TABLE.iter().find(|row| row.0 == name);
    let op = SETS
        .iter()
        .flat_map(|set| set.iter())
        .find(|op| op.name == name);
    let (Some((_, needed, arguments)), Some(op)) = (found, op) else {
        return Err(Failure::new(
            FailureKind::NeedsAdmin,
            format!("Nothing was changed: no grant of this recmcp covers `{}`. The person can do it, with sudo in a terminal or in the web console.", shown(name)),
        ));
    };
    if level < *needed {
        return Err(Failure::new(
            FailureKind::NeedsAdmin,
            format!("Nothing was changed: `{name}` needs a grant of the level `{needed}`, and this one is `{level}`. The person can give it: `sudo recmcp allow {needed}`."),
        ));
    }
    let none = Map::new();
    let given = match args {
        Value::Null => &none,
        Value::Object(given) => given,
        _ => return Err(bad_request("the arguments must be one JSON object")),
    };
    for key in given.keys() {
        if !arguments.contains(&key.as_str()) {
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
    Ok(op)
}

/// What somebody sent, short enough to repeat.
fn shown(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .take(64)
        .collect()
}

// ------------------------------------------------------------------ the helper

/// `recmcp root-helper`, which sudo starts, and with the number of the account
/// what that starts in a unit.
pub fn main(account: Option<u32>) -> anyhow::Result<()> {
    let line = match account {
        None => pass_on(),
        Some(_) => answer(account).map(|value| Answer::Ok(value).line()),
    }
    .unwrap_or_else(|failure| Answer::Failure(failure).line());
    at_most(TALKING);
    let mut stdout = io::stdout().lock();
    stdout.write_all(&line)?;
    stdout.flush()?;
    Ok(())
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

/// The account that asks. Sudo says it in a variable that it sets itself,
/// whatever the caller had in it; to the unit it is `named`.
fn who_asks(named: Option<u32>) -> Result<u32, Failure> {
    let (mut real, mut effective, mut saved) = (1, 1, 1);
    let read = unsafe { libc::getresuid(&mut real, &mut effective, &mut saved) };
    let uid = named
        .or_else(|| std::env::var("SUDO_UID").ok()?.parse().ok())
        .filter(|uid| *uid != 0);
    match uid {
        Some(uid) if read == 0 && [real, effective, saved] == [0; 3] => Ok(uid),
        _ => Err(refused(format!(
            "This is the part of recmcp that runs as root for an agent. recmcp starts it itself, as `sudo -n {} {HELPER}`, for an account that has a grant: `sudo recmcp allow prepare`.",
            crate::program().display()
        ))),
    }
}

/// Have the request carried out in a unit of the system manager, and give its
/// answer. The unit gets nothing of this process but the account's number and
/// the request, and goes on whatever becomes of this process.
fn pass_on() -> Result<Vec<u8>, Failure> {
    // `poll` calls a terminal ready that then lets a read wait for ever.
    at_most(TALKING);
    let uid = who_asks(None)?;
    grant::systemd().map_err(|why| refused(format!("Nothing was changed: {why}.")))?;
    let mut request = hear()?;
    request.push(b'\n');
    at_most(WAITING);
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

/// What the unit does.
fn answer(account: Option<u32>) -> Result<Value, Failure> {
    at_most(ANSWERING);
    let uid = who_asks(account)?;
    let request = serde_json::from_slice(&hear()?).map_err(|_| {
        bad_request(
            "The request is not one JSON line of the form {\"op\": NAME, \"args\": {…}, \"by\": \"agent\" or \"page\", \"confirmed_by\": \"person\" or \"host\"} or {\"stop\": RUN}.",
        )
    })?;
    match request {
        Request::Stop(Stop { stop }) => stop_own(&stop, uid),
        Request::Do(asked) => carry_out(asked, uid),
    }
}

fn grant_of(uid: u32) -> Result<Grant, Failure> {
    grant::find(uid).valid().map_err(|why| {
        Failure::new(
            FailureKind::NeedsAdmin,
            format!("Nothing was changed. {why}"),
        )
    })
}

/// The grant as it is at this moment, where it covers this. That it does not is
/// written down.
fn covered(uid: u32, name: &str, args: &Value) -> Result<(&'static Op, Grant), Failure> {
    grant_of(uid)
        .and_then(|grant| Ok((row(name, args, grant.level)?, grant)))
        .inspect_err(|failure| {
            if failure.kind == FailureKind::NeedsAdmin {
                refusal(uid, name, args);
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

fn carry_out(asked: Do, uid: u32) -> Result<Value, Failure> {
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
    grant::two_roots().map_err(|why| refused(format!("Nothing was changed: {why}.")))?;
    let context = Context {
        program: "recmcp",
        dev: false,
        by: asked.by,
        store: None,
        approvals: Vec::new(),
    };
    let mut task = match ops::prepare(op, &asked.args, &context)? {
        Prepared::Read(read) => {
            covered(uid, &asked.op, &asked.args)?;
            return read.read();
        }
        Prepared::Run(task) => task,
    };
    task.confirmed_by = asked.confirmed_by;

    let lock = one_change()?;
    if let Some(program) = task.command.first() {
        root_alone(Path::new(program))
            .map_err(|why| refused(format!("Nothing was changed: {why}.")))?;
    }
    if op.name.starts_with("recipe.") {
        spare_root()?;
    }
    if op.name != "recab.copy" {
        let names = match op.name {
            "recipe.update" => texts(&asked.args["names"]),
            _ => Vec::new(),
        };
        only_roots_recipes(&names)?;
    }
    // The checks took their time, and the grant may be gone by now.
    let (_, grant) = covered(uid, &asked.op, &asked.args)?;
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
    note(
        uid,
        &format!(
            "{} started as {}, level {}, asked by {}, confirmed by {}, with {}",
            op.name,
            new.run,
            grant.level,
            json!(task.by).as_str().unwrap_or_default(),
            task.confirmed_by.as_deref().unwrap_or("nobody"),
            task.args
        ),
    );
    Ok(json!(new))
}

fn texts(list: &Value) -> Vec<&str> {
    list.as_array()
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// One change at a time, for all accounts together, since there is one spare
/// root. A second one is refused and does not wait: what it was asked for may
/// make no sense after the first.
fn one_change() -> Result<File, Failure> {
    let free = grant::lock(ONE_CHANGE, Duration::ZERO).map_err(|error| {
        failed(format!(
            "Nothing was changed: {ONE_CHANGE} cannot be locked: {error}"
        ))
    })?;
    if let Some(lock) = free {
        return Ok(lock);
    }
    let going = run::list()
        .into_iter()
        .find(|run| run.running && run.record.by_helper());
    Err(refused(match going {
        Some(run) => format!(
            "Nothing was changed: one change of the spare root goes on at a time, and run {} ({}, for `{}`) has not ended. Follow it to its end and then ask again, or stop it.",
            run.record.id, run.record.title, run.record.user
        ),
        None => "Nothing was changed: one change of the spare root goes on at a time, and another one is just starting or ending. Ask again in a moment.".to_string(),
    }))
}

/// Stop what this account started through the helper, and no other run.
fn stop_own(id: &str, uid: u32) -> Result<Value, Failure> {
    let grant = grant_of(uid).inspect_err(|_| refusal(uid, "stop", &json!(id)))?;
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
/// change came from when a copy of the root wiped that change (also in the
/// middle of an update), and from where an installed package came from. A
/// person who once installed from their home left such a path behind, and
/// their agent can write there: what it put in would run in the next root as
/// root.
fn only_roots_recipes(updated: &[&str]) -> Result<(), Failure> {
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
    for path in sources.values() {
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let way = format!("The person can remove that source with `sudo recipe source remove {name}`, or do this themselves with sudo.");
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
        no(format!("{why}, and the system's own recipes are there. The person can give that back to root, or do this themselves with sudo."))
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
    let again = "The person can install it again from a source of the system, or do this themselves with sudo.";
    let record: Option<Record> = roots_json(&Path::new(STORE).join("other-root.json"))
        .map_err(|why| no(format!("{why}. {again}")))?;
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
    let receipt: Option<Receipt> = roots_json(&Path::new(SPARE).join("usr/lib/recipe/system.json"))
        .map_err(|why| no(format!("{why}.")))?;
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
fn roots_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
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
fn only_roots(folder: &Path) -> Result<(), String> {
    let ours: Vec<u64> = ["/", "/usr", "/etc", STORE, SPARE]
        .iter()
        .filter_map(|path| fs::metadata(path).ok())
        .map(|about| about.dev())
        .collect();
    let mut most = 50_000;
    within(folder, &ours, &mut most)
}

fn within(path: &Path, ours: &[u64], most: &mut usize) -> Result<(), String> {
    let path = root_alone(path)?;
    let there = path
        .ancestors()
        .find_map(|path| fs::symlink_metadata(path).ok())
        .ok_or("nothing can be read")?;
    if !ours.contains(&there.dev()) {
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

// -------------------------------------------------------- asking the helper

/// Whether the helper would do this for the account of this process now, as
/// far as can be seen from here. It looks again itself.
pub(crate) fn may(op: &Op, args: &Value) -> Result<(), Failure> {
    let level = match grant::find(euid()) {
        Found::Valid(grant) => grant.level,
        // What no grant covers is said first: a new grant would not help.
        _ => Level::Prepare,
    };
    row(op.name, args, level)?;
    grant_of(euid()).map(|_| ())
}

/// Read with root's rights what this account may not read itself. Of the
/// reads [`TABLE`] has `recab.status` alone.
pub fn read(name: &'static str) -> Result<Value, Failure> {
    let reads = SETS
        .iter()
        .flat_map(|set| set.iter())
        .any(|op| op.name == name && !op.changes);
    if !reads {
        return Err(bad_request(format!("`{name}` is no read.")));
    }
    ask(&Request::Do(Do {
        op: name.to_string(),
        args: Value::Null,
        by: By::Agent,
        confirmed_by: None,
    }))
}

/// Start a change of the system. Only what `ask.rs` allowed can be started.
/// Of its task nothing goes over but what was asked: the helper makes its own.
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

/// Stop a run that this account's agent started through the helper.
pub(crate) fn stop(id: &str) -> Result<(), Failure> {
    ask(&Request::Stop(Stop {
        stop: id.to_string(),
    }))
    .map(|_| ())
}

fn ask(request: &Request) -> Result<Value, Failure> {
    // Without a grant sudo has no rule either, and would only write down that
    // somebody tried.
    grant_of(euid())?;
    let program = crate::program().display().to_string();
    let command = [
        ops::tool("sudo"),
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
                "Nothing was changed: sudo could not start: {error}"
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
        // As sudo ends when it starts nothing.
        Err(_) if out.status.code() == Some(1) && out.stdout.is_empty() => Err(Failure {
            kind: FailureKind::NeedsAdmin,
            ..not(format!(
                "Nothing was changed: sudo did not start the helper. It said: {}\nThe person can write its rule anew: `sudo recmcp allow prepare`.",
                ops::tail(&String::from_utf8_lossy(&out.stderr)).unwrap_or_else(|| "nothing".to_string())
            ))
        }),
        Err(_) => Err(not("The helper ended without an answer. What was asked for may have started: look at the list of runs before you ask again.".to_string())),
    }
}
