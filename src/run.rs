//! One change: its task on standard input, its folder, and its detaching.
//! Everything it writes outlives this process and the one that started it.
//!
//! A run is a folder of four files: `run.json` ([`RunRecord`]), locked while
//! the run lives; `output.jsonl` ([`OutputLine`]); `end.json` ([`RunEnd`]);
//! and `control`, a socket on which `stop` is said. No end and no lock means
//! it was cut off. [`main`] is the process of a run. [`start`], [`list`],
//! [`read`] and [`stop`] are for whoever asks for runs and looks at them;
//! there is one list of runs, whichever program started them.

use crate::account::{euid, user_info};
use crate::ask::Allowed;
use crate::wire::{
    EventSink, Failure, FailureKind, ListedRun, NewRun, OutputLine, RunEnd, RunRecord, RunTask,
    Shell,
};
use anyhow::{bail, Context};
use serde::Serialize;
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::{AsRawFd, FromRawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How much of a run's output the folder keeps. The stream that goes over it
/// stops there; the other one may still use [`SPARE`].
const OUTPUT_LIMIT: u64 = 16 * 1024 * 1024;
/// Room beyond [`OUTPUT_LIMIT`] for the other stream, once one has stopped: an
/// error after too much output is mostly still kept.
const SPARE: u64 = 256 * 1024;
/// How much of a command's standard output is kept as its answer.
const ANSWER_LIMIT: u64 = 4 * 1024 * 1024;
/// How many runs a folder keeps.
const KEPT: usize = 50;
/// The exit code of a command that could not be started, as a shell gives it.
const NOT_STARTED: i32 = 127;
/// How long a command line has between SIGTERM and SIGKILL.
const SHELL_PATIENCE: Duration = Duration::from_secs(5);
/// How long the output of a stopped command line is still read after that.
const DRAIN: Duration = Duration::from_secs(2);
/// The longest piece of a line that is read at once: of a command's output,
/// and where Recipe's and recab's events come.
const TEXT_LINE: u64 = 64 * 1024;
const EVENT_LINE: u64 = 4 * 1024 * 1024;
/// What is written ahead for `end.json`, so that a full disk still has it.
const END_ROOM: usize = 4096;
/// Where root's runs are, which everyone may read.
pub const ROOT_RUNS: &str = "/var/lib/recmcp-runs";

/// Whether the peer on `control` is this process's own account or root.
fn peer_allowed(stream: &UnixStream) -> bool {
    let mut cred = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if rc != 0 || len as usize != std::mem::size_of::<libc::ucred>() {
        return false;
    }
    let mine = euid();
    cred.uid == mine || cred.uid == 0
}

/// Where a person's own runs are.
pub fn person_runs_dir() -> PathBuf {
    state_home().join("recmcp/runs")
}

/// Whose run this is, where the process that starts it knows better than the
/// account it runs as.
#[derive(Debug, Clone, Default)]
pub struct Whose {
    /// A run of root's, whatever the account.
    pub root: bool,
    /// The person who asked for it; without it, the account's name.
    pub user: Option<String>,
    /// Root's folder of runs, when it is not [`ROOT_RUNS`].
    pub root_runs: Option<PathBuf>,
}

/// Who begins a run: whose it is, and under which grant.
pub(crate) struct Beginner {
    pub(crate) whose: Whose,
    /// Set by root's helper alone.
    #[cfg(feature = "system")]
    pub(crate) level: Option<crate::grant::Level>,
}

/// Read the task, make the folder, say what the run is called and detach. What
/// stands in the way goes to whoever started it as `{"error":"…"}`.
pub fn main(whose: Whose) -> anyhow::Result<()> {
    let beginner = Beginner {
        whose,
        #[cfg(feature = "system")]
        level: None,
    };
    match read_task().and_then(|task| detach(&task, &beginner)) {
        Ok(new) => println!("{}", json!(new)),
        Err(error) => {
            println!("{}", json!({ "error": format!("{error:#}") }));
            std::process::exit(1);
        }
    }
    Ok(())
}

/// Make the folder of a run and go on with it in a process of its own, which
/// ends with the run: only whoever asked comes back from here. One thread may
/// exist and no more.
pub(crate) fn detach(task: &RunTask, beginner: &Beginner) -> anyhow::Result<NewRun> {
    let whose = &beginner.whose;
    let root = whose.root || euid() == 0;
    let dir = make_folder(root, beginner)?;
    let begun = match begin(task, root, beginner, &dir) {
        Ok(begun) => begun,
        Err(error) => {
            let _ = fs::remove_dir_all(&dir);
            return Err(error);
        }
    };
    if begun.parent {
        return Ok(NewRun { run: name_of(&dir) });
    }

    // The child: its own session, and none of the pipes of whoever asked.
    unsafe {
        libc::setsid();
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDWR);
        if null >= 0 {
            libc::dup2(null, 0);
            libc::dup2(null, 1);
            libc::dup2(null, 2);
            if null > 2 {
                libc::close(null);
            }
        }
    }
    run(task, root, &dir, begun);
    std::process::exit(0);
}

fn read_task() -> anyhow::Result<RunTask> {
    let mut line = String::new();
    io::stdin().lock().take(1024 * 1024).read_line(&mut line)?;
    let task: RunTask =
        serde_json::from_str(line.trim()).context("the task is not one JSON line")?;
    if task.command.is_empty() {
        bail!("the task names no command");
    }
    Ok(task)
}

/// What a run holds from before it is announced.
struct Begun {
    /// This is the process that is waited for, not the one that runs.
    parent: bool,
    /// The lock lives as long as the run: a reader that can take it knows the
    /// run was cut off rather than ended.
    _lock: File,
    listener: UnixListener,
    /// The command's standard input and the end that Stop closes.
    input: Option<(File, File)>,
}

/// Everything that can go wrong before the command starts.
fn begin(task: &RunTask, root: bool, beginner: &Beginner, dir: &Path) -> anyhow::Result<Begun> {
    let mode = if root { 0o644 } else { 0o600 };
    create_file(&dir.join("output.jsonl"), mode).context("could not make the run's output")?;

    // The control socket, before anything is announced: a Stop may come at once.
    let before = unsafe { libc::umask(0o177) };
    let listener = at_control(dir, UnixListener::bind);
    unsafe { libc::umask(before) };
    let listener = listener
        .with_context(|| format!("could not make the run's socket in {}", dir.display()))?;

    // Standard input of the command is the one thing Stop closes. Both ends
    // are close-on-exec so that no copy the command did not need keeps it open.
    let input = if task.stoppable {
        let mut fds = [0i32; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error()).context("could not make a pipe");
        }
        Some(unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) })
    } else {
        None
    };

    // `run.json` gets its name once it is whole and locked, so that nobody
    // ever sees this run without its lock. Nobody else may open it before
    // either: whoever can read a file can lock it.
    let user = user_of(&beginner.whose);
    let record = RunRecord {
        id: name_of(dir),
        op: task.op.clone(),
        args: task.args.clone(),
        title: task.title.clone(),
        command: shown(&task.command),
        user,
        started: unix_secs(),
        stoppable: task.stoppable,
        by: task.by,
        confirmed_by: task.confirmed_by.clone(),
        #[cfg(feature = "system")]
        level: beginner.level.map(|level| level.to_string()),
    };
    let unnamed = dir.join("run.json.new");
    let mut lock = create_file(&unnamed, 0o600).context("could not make run.json")?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::last_os_error()).context("could not lock run.json");
    }
    lock.write_all(&serde_json::to_vec(&record)?)
        .and_then(|()| lock.set_permissions(Permissions::from_mode(mode)))
        .and_then(|()| fs::rename(&unnamed, dir.join("run.json")))
        .context("could not write run.json")?;
    // Room for the end, while there is room: the run may fill the disk.
    let _ = create_file(&dir.join("end.json.new"), mode)
        .and_then(|mut file| file.write_all(&[b' '; END_ROOM]));

    let child = unsafe { libc::fork() };
    if child < 0 {
        return Err(io::Error::last_os_error()).context("could not detach");
    }
    Ok(Begun {
        parent: child > 0,
        _lock: lock,
        listener,
        input,
    })
}

/// The person a run is for, as its record names them.
fn user_of(whose: &Whose) -> String {
    whose
        .user
        .clone()
        .filter(|name| !name.is_empty())
        .or_else(|| user_info(euid()).map(|info| info.name))
        .unwrap_or_else(|| euid().to_string())
}

fn name_of(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A new folder among the runs, which keep their newest 50. Its mode, and that
/// of every file in it, does not depend on the umask.
fn make_folder(root: bool, beginner: &Beginner) -> anyhow::Result<PathBuf> {
    let base = if root {
        match &beginner.whose.root_runs {
            Some(dir) if !dir.as_os_str().is_empty() => dir.clone(),
            _ => PathBuf::from(ROOT_RUNS),
        }
    } else {
        person_runs_dir()
    };
    let mode = if root { 0o755 } else { 0o700 };
    fs::create_dir_all(&base)
        .and_then(|()| fs::set_permissions(&base, Permissions::from_mode(mode)))
        .with_context(|| format!("could not make {}", base.display()))?;
    prune(&base, beginner);
    let dir = base.join(format!("r-{}-{}", unix_secs(), random_hex(8)?));
    fs::create_dir(&dir)
        .and_then(|()| fs::set_permissions(&dir, Permissions::from_mode(mode)))
        .with_context(|| format!("could not make {}", dir.display()))?;
    Ok(dir)
}

/// Make room for one more. Only a folder whose `run.json` can be read and whose
/// lock is not held is removed: a run that is going, or whose record is not
/// readable, is left alone. One that wrote its end is over, whoever holds a
/// lock on it: everyone can lock a file that everyone may read.
///
/// What an agent has done through root's helper makes room among that
/// account's runs of this kind only: however many it starts, the record of
/// what others did stays.
fn prune(base: &Path, beginner: &Beginner) {
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    #[cfg(feature = "system")]
    let helped = beginner.level.is_some();
    #[cfg(not(feature = "system"))]
    let helped = false;
    let user = user_of(&beginner.whose);
    let mut runs: Vec<(u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| Some((read_record(&entry.path())?, entry.path())))
        .filter(|(record, _)| record.by_helper() == helped && (!helped || record.user == user))
        .map(|(record, path)| (record.started, path))
        .collect();
    runs.sort_by_key(|run| std::cmp::Reverse(run.0));
    for (_, path) in runs.into_iter().skip(KEPT - 1) {
        // `run.json` first: without it a half-removed run is no run any more.
        let over = state(&path).is_some_and(|(running, _)| !running);
        if over && fs::remove_file(path.join("run.json")).is_ok() {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

pub fn read_record(dir: &Path) -> Option<RunRecord> {
    serde_json::from_slice(&fs::read(dir.join("run.json")).ok()?).ok()
}

/// Whether a run is going, and its end when it has one. Neither means that it
/// was cut off. None when there is no such run, or no longer.
///
/// In this order. A run writes its last line, then its end, then lets go of its
/// lock: so behind a free lock an end that was written is found, and with an
/// end in hand every line can be read.
pub fn state(dir: &Path) -> Option<(bool, Option<RunEnd>)> {
    let locked = locked(dir);
    let end: Option<RunEnd> = fs::read(dir.join("end.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    if !locked && end.is_none() && !dir.join("run.json").exists() {
        return None;
    }
    Some((locked && end.is_none(), end))
}

/// Whether a run still holds its `run.json` lock. The test shares its lock, so
/// that two who test at once do not see each other.
fn locked(dir: &Path) -> bool {
    File::open(dir.join("run.json")).is_ok_and(|file| unsafe {
        libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) != 0
    })
}

/// Use a run's `control` socket by a path that is short whatever the folder is
/// called: a socket's address holds 107 bytes, and a home may be longer.
pub fn at_control<T>(dir: &Path, then: impl FnOnce(String) -> io::Result<T>) -> io::Result<T> {
    let dir = File::open(dir)?;
    then(format!("/proc/self/fd/{}/control", dir.as_raw_fd()))
}

/// A new file with exactly this mode.
fn create_file(path: &Path, mode: u32) -> io::Result<File> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)?;
    file.set_permissions(Permissions::from_mode(mode))?;
    Ok(file)
}

fn run(task: &RunTask, root: bool, dir: &Path, begun: Begun) {
    let (stdin, stop) = match begun.input {
        Some((read, write)) => (Stdio::from(read), Some(write)),
        None => (Stdio::null(), None),
    };
    let sink = Arc::new(Mutex::new(Sink::new(dir.join("output.jsonl"))));

    // In `/`: Recipe takes a file called like a program in the current folder
    // for the recipe, and a person's home may hold one.
    let mut command = Command::new(&task.command[0]);
    command
        .args(&task.command[1..])
        .current_dir("/")
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let typed = task.shell.as_ref().and_then(|shell| shell.input.clone());
    if let Some(Shell { folder, .. }) = &task.shell {
        command.current_dir(folder).process_group(0);
        // What the account installed is found first.
        if let Some(path) = with_account_programs() {
            command.env("PATH", path);
        }
        command.stdin(if typed.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            sink.lock().unwrap().say(&format!(
                "`{}` could not start: {error}",
                shown(&task.command)
            ));
            write_end(dir, root, Some(NOT_STARTED), None, None);
            return;
        }
    };

    // A command line reads what it was given and then the end of it. It may
    // never read it, so nobody waits for that.
    if let (Some(text), Some(mut pipe)) = (typed, child.stdin.take()) {
        thread::spawn(move || pipe.write_all(text.as_bytes()));
    }

    // Stop: close the command's input, and for a person's own run, ask it to
    // end, which reaches a command that is not a change through sudo.
    let pid = Arc::new(AtomicI32::new(child.id() as i32));
    let asked = Arc::new(AtomicBool::new(false));
    // Set when a stopped command line's output is not waited for any longer.
    let given_up = Arc::new(AtomicBool::new(false));
    {
        let pid = pid.clone();
        let asked = asked.clone();
        let given_up = given_up.clone();
        let group = task.shell.is_some();
        let mut stop = stop;
        let listener = begun.listener;
        thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                if !peer_allowed(&stream) {
                    continue;
                }
                let mut said = [0u8; 4];
                if stream.read_exact(&mut said).is_ok() && &said == b"stop" {
                    asked.store(true, Ordering::SeqCst);
                    drop(stop.take());
                    if group {
                        end_group(&pid);
                        // What left the group got no signal, and may hold the
                        // output open for good.
                        thread::sleep(DRAIN);
                        given_up.store(true, Ordering::SeqCst);
                        continue;
                    }
                    let pid = pid.load(Ordering::SeqCst);
                    if !root && pid > 0 {
                        unsafe { libc::kill(pid, libc::SIGTERM) };
                    }
                }
            }
        });
    }

    // A command line of the agent's is text, however its output looks: what
    // it prints is never taken for Recipe's events.
    let commandline = task.shell.is_some();
    let events_on_stdout = task.events == EventSink::Stdout && !commandline;
    let stdout = child.stdout.take().expect("stdout was piped");
    let stderr = child.stderr.take().expect("stderr was piped");
    let out_sink = sink.clone();
    let out = thread::spawn(move || {
        if commandline {
            pump(stdout, &out_sink, false);
            None
        } else if events_on_stdout {
            pump(stdout, &out_sink, true);
            None
        } else {
            read_answer(stdout, &out_sink)
        }
    });
    let err_sink = sink.clone();
    let err = thread::spawn(move || pump(stderr, &err_sink, !events_on_stdout && !commandline));

    let status = child.wait();
    // What a command line left running still belongs to the run, and Stop must
    // reach it: its group keeps its number until the last of it has ended.
    if task.shell.is_none() {
        pid.store(0, Ordering::SeqCst);
    }
    let mut pause = FIRST_PAUSE;
    while !(out.is_finished() && err.is_finished()) && !given_up.load(Ordering::SeqCst) {
        thread::sleep(pause);
        pause = (pause * 3 / 2).min(LONGEST_PAUSE);
    }
    let finished = out.is_finished() && err.is_finished();
    let answer = if finished {
        let _ = err.join();
        out.join().unwrap_or_default()
    } else {
        None
    };
    // Held until the process ends: no line comes after the end.
    let mut last = sink.lock().unwrap_or_else(PoisonError::into_inner);
    if !finished {
        last.say(
            "Stopped. A program that had detached itself still held the output, and may still run.",
        );
    }
    last.close();
    pid.store(0, Ordering::SeqCst);
    let (code, signal) = match status {
        Ok(status) => (status.code(), status.signal()),
        Err(_) => (None, None),
    };
    let code = match signal {
        Some(signal) if !asked.load(Ordering::SeqCst) => Some(128 + signal),
        _ => code,
    };
    write_end(dir, root, code, signal, answer);
    std::mem::forget(last);
}

/// `PATH` with the account's own programs (`~/.local/share/recipe/profile/bin`)
/// in front, where they are not yet.
fn with_account_programs() -> Option<std::ffi::OsString> {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty())?;
    let mine = PathBuf::from(home).join(".local/share/recipe/profile/bin");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut folders: Vec<PathBuf> = std::env::split_paths(&path).collect();
    if folders.contains(&mine) {
        folders.retain(|folder| folder != &mine);
    }
    folders.insert(0, mine);
    std::env::join_paths(folders).ok()
}

/// Ask a command line and everything it started to end, and make it end when
/// it has not after [`SHELL_PATIENCE`]. Once all of it has ended the number of
/// its group may be another's, and nothing is sent.
fn end_group(pid: &Arc<AtomicI32>) {
    let send = |signal: i32| {
        let pid = pid.load(Ordering::SeqCst);
        if pid > 0 {
            unsafe { libc::kill(-pid, signal) };
        }
        pid > 0
    };
    if !send(libc::SIGTERM) {
        return;
    }
    let until = Instant::now() + SHELL_PATIENCE;
    while Instant::now() < until {
        if pid.load(Ordering::SeqCst) == 0 {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    send(libc::SIGKILL);
}

fn write_end(
    dir: &Path,
    root: bool,
    code: Option<i32>,
    signal: Option<i32>,
    answer: Option<Value>,
) {
    let end = RunEnd {
        code,
        signal,
        ended: unix_secs(),
        answer,
    };
    let temporary = dir.join("end.json.new");
    let mode = if root { 0o644 } else { 0o600 };
    // Over the room that was written ahead, where there is one.
    let file = OpenOptions::new()
        .write(true)
        .open(&temporary)
        .or_else(|_| create_file(&temporary, mode));
    let written = file.and_then(|mut file| {
        let mut whole = |end: &RunEnd| {
            let mut bytes = serde_json::to_vec(end)?;
            // Blanks over the rest: cutting the file off can wait for the disk.
            let there = file.metadata()?.len() as usize;
            bytes.resize(bytes.len().max(there), b' ');
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&bytes)
        };
        // Without the answer, where the whole end does not fit.
        whole(&end).or_else(|_| {
            whole(&RunEnd {
                answer: None,
                ..end.clone()
            })
        })
    });
    if written.is_ok() {
        let _ = fs::rename(&temporary, dir.join("end.json"));
    }
}

/// One line of a command's output, as `output.jsonl` keeps it.
struct Sink {
    file: File,
    n: u64,
    bytes: u64,
    /// The line that says that one of the two streams stopped, once it has.
    stopped: Option<u64>,
    /// The last write failed, so half a line may stand at the end.
    broken: bool,
}

impl Sink {
    fn new(path: PathBuf) -> Self {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap_or_else(|_| File::create("/dev/null").expect("/dev/null"));
        Sink {
            file,
            n: 1,
            bytes: 0,
            stopped: None,
            broken: false,
        }
    }

    /// One line into the file, on a line of its own.
    fn put(&mut self, mut bytes: Vec<u8>) {
        bytes.push(b'\n');
        if self.broken {
            bytes.insert(0, b'\n');
        }
        self.broken = self
            .file
            .write_all(&bytes)
            .and_then(|()| self.file.flush())
            .is_err();
    }

    /// One line of a stream. False when it no longer fits: that is said in its
    /// place, and the stream it came from writes nothing after it.
    #[must_use]
    fn write(&mut self, line: OutputLine) -> bool {
        let Ok(bytes) = serde_json::to_vec(&line) else {
            return true;
        };
        let length = bytes.len() as u64 + 1;
        let room = match self.stopped {
            Some(_) => OUTPUT_LIMIT + SPARE,
            None => OUTPUT_LIMIT,
        };
        if self.bytes + length > room {
            if self.stopped.is_some() {
                self.say("The command's other output stopped here too: there is no room left.");
            } else {
                self.stopped = Some(self.n);
                self.say("Output stopped here: this run reached 16 MiB.");
            }
            return false;
        }
        self.bytes += length;
        self.put(bytes);
        self.n += 1;
        true
    }

    /// A line of a stream as text, as [`Sink::write`] does it.
    #[must_use]
    fn text(&mut self, text: &str) -> bool {
        self.write(OutputLine::Text {
            n: self.n,
            at: unix_secs(),
            text: text.to_string(),
        })
    }

    /// A sentence of the run's own, which is written however full the output is.
    fn say(&mut self, text: &str) {
        let line = OutputLine::Text {
            n: self.n,
            at: unix_secs(),
            text: text.to_string(),
        };
        if let Ok(bytes) = serde_json::to_vec(&line) {
            self.put(bytes);
            self.n += 1;
        }
    }

    /// The end of the output. Who reads only the newest lines must see that some
    /// are missing, so that is said again when lines followed the place.
    fn close(&mut self) {
        if let Some(at) = self.stopped.filter(|at| self.n > at + 1) {
            self.say(&format!(
                "Not all of the output was kept: part of it stopped at line {at}."
            ));
        }
    }
}

/// Read one stream, line by line: JSON events when they come there, anything
/// else as text. All of it is read, so that the command is never left waiting,
/// but no more is held at once than one piece of a line. Returns at the end of
/// a line are not kept.
fn pump(stream: impl Read, sink: &Mutex<Sink>, events: bool) {
    let mut reader = BufReader::new(stream);
    let mut buffer = Vec::new();
    // A longer line goes on in pieces, so that output without line breaks does
    // not gather in memory. An event cut in two would be read as text.
    let longest = if events { EVENT_LINE } else { TEXT_LINE };
    // An earlier piece of the line that is being read was written.
    let mut begun = false;
    loop {
        // What the last piece left over is in front.
        let room = longest - buffer.len() as u64;
        let _ = (&mut reader).take(room).read_until(b'\n', &mut buffer);
        if buffer.is_empty() {
            break;
        }
        let ended = buffer.ends_with(b"\n");
        let unfinished = !ended && buffer.len() as u64 == longest;
        // A character on the edge of two pieces belongs to the next one.
        let whole = match std::str::from_utf8(&buffer) {
            Err(error) if unfinished && error.error_len().is_none() => error.valid_up_to(),
            _ => buffer.len(),
        };
        let text = String::from_utf8_lossy(&buffer[..whole]);
        let text = text.trim_end_matches(['\r', '\n']);
        // An empty line is a line, but nothing is no piece of one.
        if !text.is_empty() || !(begun || unfinished) {
            let mut sink = sink.lock().unwrap();
            let kept = match serde_json::from_str::<Value>(text) {
                Ok(event) if events && event.is_object() => {
                    let n = sink.n;
                    sink.write(OutputLine::Event {
                        n,
                        at: unix_secs(),
                        event,
                    })
                }
                _ => sink.text(text),
            };
            drop(sink);
            if !kept {
                let _ = io::copy(&mut reader, &mut io::sink());
                break;
            }
            begun = true;
        }
        begun = begun && !ended;
        // Returns on the edge may be the end of the line, so they wait for the
        // next piece. One stands for them all: more do nothing on a screen.
        let returned = unfinished && buffer[..whole].ends_with(b"\r");
        buffer.drain(..if returned { whole - 1 } else { whole });
    }
}

/// The result the command printed. What is no JSON is output like any other.
/// All of it is read, whatever its length, so that the command is never left
/// waiting for its output to be taken.
fn read_answer(mut stdout: impl Read, sink: &Mutex<Sink>) -> Option<Value> {
    let mut bytes = Vec::new();
    let _ = (&mut stdout).take(ANSWER_LIMIT).read_to_end(&mut bytes);
    let _ = io::copy(&mut stdout, &mut io::sink());
    let answer = serde_json::from_slice(&bytes).ok();
    if answer.is_none() {
        for line in String::from_utf8_lossy(&bytes).lines() {
            if !sink.lock().unwrap().text(line) {
                break;
            }
        }
    }
    answer
}

// ------------------------------------------------- starting and looking at runs

/// The most lines one [`read`] gives.
const LINES_PER_READ: usize = 500;
/// So little output is read through rather than searched.
const READ_THROUGH: u64 = 16 * 1024;
/// The time between two looks of whoever waits for a run or for its output to
/// end: short at first, for a command that ends at once, and growing to the
/// longest.
const FIRST_PAUSE: Duration = Duration::from_millis(2);
const LONGEST_PAUSE: Duration = Duration::from_millis(150);

/// What one look at a run gives: the run as it is, its lines from the number
/// that was asked for, and the number to ask for next. With `more` there are
/// lines left to ask for, also when the run has ended.
#[derive(Debug, Clone, Serialize)]
pub struct Look {
    pub run: ListedRun,
    pub lines: Vec<OutputLine>,
    pub next: u64,
    pub more: bool,
}

/// Start a change that outlives this process, and learn its number. Only what
/// `ask.rs` allowed can be started.
pub fn start(allowed: Allowed) -> Result<NewRun, Failure> {
    #[cfg(feature = "system")]
    if allowed.through_helper() {
        return crate::helper::start(allowed);
    }
    let task = allowed.into_task()?;
    let not_started = |why: &dyn std::fmt::Display| {
        Failure::new(
            FailureKind::Failed,
            format!("The change could not start: {why}"),
        )
    };
    let mut command = Command::new(crate::program());
    command
        .arg("run")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let line = serde_json::to_string(&task).map_err(|error| not_started(&error))?;
    let mut child = command.spawn().map_err(|error| not_started(&error))?;
    let mut stdin = child.stdin.take().expect("stdin was piped");
    let sent = stdin.write_all(format!("{line}\n").as_bytes());
    drop(stdin);
    let mut answer = String::new();
    let heard = child
        .stdout
        .take()
        .expect("stdout was piped")
        .read_to_string(&mut answer);
    let _ = child.wait();
    sent.map_err(|error| not_started(&error))?;
    heard.map_err(|error| not_started(&error))?;
    let answer: Value = serde_json::from_str(answer.trim()).unwrap_or_default();
    if let Some(why) = answer.get("error").and_then(Value::as_str) {
        return Err(not_started(&why));
    }
    serde_json::from_value(answer).map_err(|_| not_started(&"it did not say what it is called."))
}

/// The folders runs are read from, with whether root owns them.
fn folders() -> Vec<(PathBuf, bool)> {
    let root = (PathBuf::from(ROOT_RUNS), true);
    if euid() == 0 {
        vec![root]
    } else {
        vec![(person_runs_dir(), false), root]
    }
}

/// Whether this can be the number of a run: it becomes a path.
pub fn valid_run_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.starts_with("r-")
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn locate(id: &str) -> Result<(PathBuf, bool), Failure> {
    if !valid_run_id(id) {
        return Err(Failure::new(FailureKind::BadRequest, "That is not a run."));
    }
    folders()
        .into_iter()
        .map(|(dir, root)| (dir.join(id), root))
        .find(|(dir, _)| dir.join("run.json").is_file())
        .ok_or_else(gone)
}

fn gone() -> Failure {
    Failure::new(
        FailureKind::Gone,
        "That run is not here. It may have been removed.",
    )
}

/// A run as it is now. None when its record cannot be read, or no longer.
fn look(dir: &Path) -> Option<ListedRun> {
    let record = read_record(dir)?;
    let (running, end) = state(dir)?;
    Some(ListedRun {
        record,
        end,
        running,
    })
}

/// A run of this account's, and when it last changed, in Unix seconds: one it
/// started itself, or one root's helper started for it. None for everything
/// else, also where everyone may read it.
pub(crate) fn mine(id: &str) -> Option<(ListedRun, u64)> {
    let (dir, root) = locate(id).ok()?;
    let run = look(&dir)?;
    if root && euid() != 0 {
        let name = user_info(euid())?.name;
        if !run.record.by_helper() || run.record.user != name {
            return None;
        }
    }
    let changed = match &run.end {
        Some(end) => end.ended,
        None => fs::metadata(dir.join("output.jsonl"))
            .and_then(|output| output.modified())
            .ok()
            .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
            .map_or(run.record.started, |at| at.as_secs()),
    };
    Some((run, changed))
}

/// Whether Recipe or recab itself says that it ended because it was told to
/// stop: Recipe in its result, recab with its exit code for that.
pub fn says_stopped(record: &RunRecord, end: &RunEnd) -> bool {
    const RECAB_STOPPED: i32 = 23;
    if record.op.starts_with("recab.") {
        return end.code == Some(RECAB_STOPPED);
    }
    record.op.starts_with("recipe.")
        && end.code != Some(0)
        && end.answer.as_ref().is_some_and(|answer| answer["stopped"] == true)
}

/// The single canonical state word for a run: `"running"`, `"finished"`,
/// `"stopped"`, `"failed"`, or `"cut off"`.
pub fn outcome(listed: &ListedRun) -> &'static str {
    if listed.running {
        return "running";
    }
    match &listed.end {
        Some(end)
            if (end.signal.is_some() && end.code.is_none())
                || says_stopped(&listed.record, end)
                || end.code == Some(143)
                || end.code == Some(130) =>
        {
            "stopped"
        }
        Some(end) if end.code == Some(0) => "finished",
        Some(_) => "failed",
        None => "cut off",
    }
}

/// Every run this account may see, newest first.
pub fn list() -> Vec<ListedRun> {
    let mut runs: Vec<ListedRun> = folders()
        .iter()
        .filter_map(|(dir, _)| fs::read_dir(dir).ok())
        .flat_map(|entries| entries.flatten())
        .filter_map(|entry| look(&entry.path()))
        .collect();
    runs.sort_by(|a, b| (b.record.started, &b.record.id).cmp(&(a.record.started, &a.record.id)));
    runs
}

/// Read a run from its line `from` (the first is 1). When there is nothing new
/// and the run still goes, wait up to `wait` for a line or the end; `cancelled`
/// ends the wait, never the run. A run that was cut off has neither
/// `running` nor an end.
pub fn read(
    id: &str,
    from: u64,
    wait: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<Look, Failure> {
    read_on(id, &mut 0, from, wait, cancelled)
}

/// [`read`] for a follower that keeps its place: `offset` is 0 at first, and
/// then what the last look left there, with its `next` as `from`.
pub(crate) fn read_on(
    id: &str,
    offset: &mut u64,
    from: u64,
    wait: Duration,
    cancelled: &dyn Fn() -> bool,
) -> Result<Look, Failure> {
    let (dir, _) = locate(id)?;
    let until = Instant::now() + wait;
    let mut pause = FIRST_PAUSE;
    loop {
        // In this order: behind an end that was written every line can be read.
        let run = look(&dir).ok_or_else(gone)?;
        let lines = lines_from(&dir.join("output.jsonl"), offset, from);
        if !lines.is_empty() || !run.running || cancelled() || Instant::now() >= until {
            let next = lines.last().map_or(from.max(1), |line| number(line) + 1);
            let more = lines.len() == LINES_PER_READ;
            return Ok(Look {
                run,
                lines,
                next,
                more,
            });
        }
        thread::sleep(pause);
        pause = (pause * 3 / 2).min(LONGEST_PAUSE);
    }
}

/// Every whole line a run has written, in order, in one reading of its output
/// (at most [`OUTPUT_LIMIT`] and [`SPARE`]).
pub(crate) fn each_line(id: &str, mut hear: impl FnMut(OutputLine)) -> Result<(), Failure> {
    let (dir, _) = locate(id)?;
    let Ok(file) = File::open(dir.join("output.jsonl")) else {
        return Ok(());
    };
    let mut reader = BufReader::new(file);
    let mut buffer = Vec::new();
    loop {
        buffer.clear();
        let read = reader.read_until(b'\n', &mut buffer).unwrap_or(0);
        // Nothing more, or half a line that the run is still writing.
        if read == 0 || !buffer.ends_with(b"\n") {
            return Ok(());
        }
        if let Ok(line) = serde_json::from_slice::<OutputLine>(&buffer) {
            hear(line);
        }
    }
}

/// The number of one line of a run.
fn number(line: &OutputLine) -> u64 {
    match line {
        OutputLine::Event { n, .. } | OutputLine::Text { n, .. } => *n,
    }
}

/// The whole lines after `offset` from the number `from` on, at most
/// [`LINES_PER_READ`]. `offset` moves past what needs no second look.
fn lines_from(output: &Path, offset: &mut u64, from: u64) -> Vec<OutputLine> {
    let mut lines = Vec::new();
    let Ok(mut file) = File::open(output) else {
        return lines;
    };
    if from > 1 {
        *offset = before_line(&file, *offset, from).unwrap_or(*offset);
    }
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return lines;
    }
    let mut reader = BufReader::new(file);
    let mut buffer = Vec::new();
    while lines.len() < LINES_PER_READ {
        buffer.clear();
        let read = reader.read_until(b'\n', &mut buffer).unwrap_or(0);
        // Nothing more, or half a line that the run is still writing.
        if !buffer.ends_with(b"\n") {
            break;
        }
        *offset += read as u64;
        if let Ok(line) = serde_json::from_slice::<OutputLine>(&buffer) {
            if number(&line) >= from {
                lines.push(line);
            }
        }
    }
    lines
}

/// The start of a line at or shortly before the line `from`, at `low` or later,
/// where `low` is the start of a line too. Found by halving: the numbers in an
/// output only grow. A line that cannot be read says nothing and is passed over.
fn before_line(mut file: &File, mut low: u64, from: u64) -> io::Result<u64> {
    let mut high = file.metadata()?.len();
    let mut buffer = Vec::new();
    while high.saturating_sub(low) > READ_THROUGH {
        let middle = low + (high - low) / 2;
        file.seek(SeekFrom::Start(middle))?;
        let mut reader = BufReader::new(file.take(high - middle));
        // The middle is somewhere in a line: the first whole one is behind it.
        let mut at = middle + reader.skip_until(b'\n')? as u64;
        let found = loop {
            buffer.clear();
            at += reader.read_until(b'\n', &mut buffer)? as u64;
            if !buffer.ends_with(b"\n") {
                break None;
            }
            if let Ok(line) = serde_json::from_slice::<OutputLine>(&buffer) {
                break Some(number(&line));
            }
        };
        match found {
            Some(n) if n < from => low = at,
            _ => high = middle,
        }
    }
    Ok(low)
}

/// Tell a run to stop. That it was told is all this says: how it ended is in
/// its `end.json`.
pub fn stop(id: &str) -> Result<(), Failure> {
    let (dir, root_run) = locate(id)?;
    let record = read_record(&dir).ok_or_else(gone)?;
    if !record.stoppable {
        return Err(Failure::new(
            FailureKind::Refused,
            "This run cannot be stopped once it has started.",
        ));
    }
    if root_run && euid() != 0 {
        #[cfg(feature = "system")]
        if record.by_helper() {
            return crate::helper::stop(id);
        }
        return Err(Failure::new(
            FailureKind::NeedsAdmin,
            "This run is the administrator's, and only administrator access stops it.",
        ));
    }
    at_control(&dir, UnixStream::connect)
        .and_then(|mut stream| stream.write_all(b"stop"))
        .map_err(|_| Failure::new(FailureKind::Gone, "That run has already ended."))
}

// --------------------------------------------------------------------- helpers

/// Unix seconds now.
pub fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A time as the protocol writes one: `2026-12-17T10:20:30Z`.
pub(crate) fn utc(seconds: u64) -> String {
    let mut text = [0u8; 32];
    let length = unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        libc::gmtime_r(&(seconds as _), &mut parts);
        libc::strftime(
            text.as_mut_ptr().cast(),
            text.len(),
            c"%Y-%m-%dT%H:%M:%SZ".as_ptr(),
            &parts,
        )
    };
    String::from_utf8_lossy(&text[..length]).into_owned()
}

/// Random bytes as lowercase hex, from `/dev/urandom`.
pub fn random_hex(bytes: usize) -> io::Result<String> {
    let mut buffer = vec![0u8; bytes];
    File::open("/dev/urandom")?.read_exact(&mut buffer)?;
    let mut text = String::with_capacity(bytes * 2);
    for byte in buffer {
        text.push_str(&format!("{byte:02x}"));
    }
    Ok(text)
}

/// A command as one line, for showing.
pub fn shown(command: &[String]) -> String {
    command
        .iter()
        .map(|argument| {
            if argument.is_empty()
                || argument
                    .chars()
                    .any(|c| c.is_whitespace() || "'\"\\$`".contains(c))
            {
                format!("'{}'", argument.replace('\'', "'\\''"))
            } else {
                argument.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// `$XDG_STATE_HOME`, else `$HOME/.local/state`.
fn state_home() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_STATE_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home).join(".local/state");
        }
    }
    PathBuf::from(".")
}
