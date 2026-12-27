//! The operations only a container has: what it is, its processes, its files,
//! one command line, and the Containerfile that makes it again.
//!
//! Files are opened the careful way. A path is walked one name at a time from
//! `/`, each name opened with `O_PATH | O_NOFOLLOW`, and what was opened is
//! looked at (`fstat`) before it is used. A link anywhere on the way is not
//! followed: the answer says where it leads. A device, a pipe or a socket is
//! never opened. A regular file is opened for reading through the descriptor
//! that was just looked at, so a path that changes between the check and the
//! use makes no difference. Writing makes a new file beside the old one and
//! renames it over.

use super::{bad_request, failed, recipe, Answer, Argument, Call, Context, Ctx, Kind, Op, Own, Prepared, Read, Who};
use crate::account::{euid, user_info};
use crate::run;
use crate::wire::{EventSink, Failure, FailureKind, RunTask, Shell};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{CStr, CString, OsStr};
use std::fmt;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

// ------------------------------------------------------------------ the table

const PATH: Argument = Argument::new("path", Kind::Path);

/// The operations of a container. None of them needs more than the account's
/// own rights.
pub static OPS: &[Op] = &[
    Op {
        name: "container.about",
        arguments: &[],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "container.processes",
        arguments: &[],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "files.list",
        arguments: &[PATH],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "files.read",
        arguments: &[
            PATH,
            Argument::new("from_line", Kind::Other(check_from_line)).optional(),
            Argument::new("lines", Kind::Other(check_lines)).optional(),
        ],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "files.write",
        arguments: &[
            PATH,
            Argument::new("text", Kind::Other(check_file_text)),
            Argument::new("expect_sha256", Kind::Other(check_sha256)).optional(),
        ],
        who: Who::Person,
        answer: Answer::Json,
        changes: true,
        build,
    },
    Op {
        name: "command.run",
        arguments: &[
            Argument::new("command", Kind::Other(check_command)),
            Argument::new("folder", Kind::Folder).optional(),
            Argument::new("input", Kind::Other(check_input)).optional(),
        ],
        who: Who::Person,
        answer: Answer::Run {
            events: EventSink::Stdout,
            stoppable: true,
        },
        changes: true,
        build,
    },
    Op {
        name: "image.containerfile",
        arguments: &[
            Argument::new("names", Kind::Names).optional(),
            Argument::new("from", Kind::Other(check_image)).optional(),
        ],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
];

/// The longest command line a question can show whole: the question is at
/// most 2 KB, and the command is most of it.
pub const COMMAND_MAX: usize = 1400;
/// The most text `files.write` takes.
pub const WRITE_MAX: usize = 256 * 1024;
/// The most a file may hold for its `sha256` to be given and checked.
pub const HASH_MAX: u64 = 8 * 1024 * 1024;
/// How much of a file one read shows, in bytes of text.
pub const SHOWN_MAX: usize = 10_000;
/// How many names of a folder one read shows.
pub const ENTRIES_SHOWN: usize = 200;
/// A folder with more than this many names is read no further.
const ENTRIES_READ: usize = 20_000;
/// A line longer than this is cut when it is shown.
const LINE_MAX: usize = 2_000;
/// The most a read looks through when the file is too big to be taken whole.
const SCAN_MAX: u64 = 64 * 1024 * 1024;

fn build(call: &Call, context: &Context) -> Result<Prepared, Failure> {
    let own = |own: Box<dyn Own>| Prepared::Read(Read::own(Boxed(own)));
    Ok(match call.name() {
        "container.about" => own(Box::new(About {
            recipe: recipe::program(context),
        })),
        "container.processes" => own(Box::new(Processes)),
        "files.list" => own(Box::new(Look {
            path: given(call, "path"),
            from_line: 1,
            lines: 0,
            folder_only: true,
        })),
        "files.read" => own(Box::new(Look {
            path: given(call, "path"),
            // Not `Call::number`, which stops at 65535.
            from_line: call.args()["from_line"].as_u64().unwrap_or(1),
            lines: call.number("lines").map_or(200, usize::from),
            folder_only: false,
        })),
        "files.write" => own(Box::new(Write {
            path: given(call, "path"),
            text: given(call, "text"),
            expect: call.text("expect_sha256").map(str::to_ascii_lowercase),
        })),
        "command.run" => {
            let command = given(call, "command");
            let folder = match call.text("folder") {
                Some(folder) => PathBuf::from(folder),
                None => default_folder(),
            };
            if !folder.is_dir() {
                return Err(bad_request(format!(
                    "The folder {} is not here, so the command cannot start in it. Leave `folder` out, or name one that exists.",
                    folder.display()
                )));
            }
            Prepared::Run(RunTask {
                op: "command.run".to_string(),
                // The input stood in the question, and is not kept in the record.
                args: json!({"command": command, "folder": folder}),
                title: format!("Command: {}", first_line(&command, 60)),
                command: vec!["/bin/sh".to_string(), "-c".to_string(), command, "sh".to_string()],
                events: EventSink::Stdout,
                stoppable: true,
                by: call.by(),
                shell: Some(Shell {
                    folder,
                    input: call.text("input").map(str::to_string),
                }),
                confirmed_by: None,
            })
        }
        "image.containerfile" => own(Box::new(Containerfile {
            recipe: recipe::program(context),
            store: recipe::store(context),
            names: call.texts("names").iter().map(|name| name.to_string()).collect(),
            from: call.text("from").map(str::to_string),
        })),
        other => return Err(bad_request(format!("`{other}` is not a container operation."))),
    })
}

/// `Own` wants a sized type; the rows hand over boxes.
#[derive(Debug)]
struct Boxed(Box<dyn Own>);

impl Own for Boxed {
    fn compose(&self, ctx: &Ctx) -> Result<Value, Failure> {
        self.0.compose(ctx)
    }
}

fn given(call: &Call, name: &str) -> String {
    call.text(name).unwrap_or_default().to_string()
}

/// The first line of a text, cut at `most` characters.
pub fn first_line(text: &str, most: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut shown: String = line.chars().take(most).collect();
    if line.chars().count() > most {
        shown.push('…');
    }
    shown
}

// ---------------------------------------------------------------- the checks

/// Whether a character may not stand in text a person reads in a question:
/// control characters (a line break and a tab are fine), direction marks and
/// characters without width.
pub fn hidden_character(character: char) -> bool {
    (character.is_control() && character != '\n' && character != '\t')
        || matches!(
            character,
            '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{feff}'
                | '\u{00ad}'
        )
}

fn check_command(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| super::wrong(op, argument, "text"))?;
    if text.trim().is_empty() {
        return Err(bad_request("`command` is empty."));
    }
    if text.len() > COMMAND_MAX {
        return Err(bad_request(format!(
            "The command is {} bytes long, and a question can show {COMMAND_MAX}. Write the commands into a file with `write_file`, and run that file.",
            text.len()
        )));
    }
    if let Some(bad) = text.chars().find(|character| hidden_character(*character)) {
        return Err(bad_request(format!(
            "The command holds a character the person could not see in the question (U+{:04X}). Write the commands into a file with `write_file` if they need it.",
            bad as u32
        )));
    }
    Ok(Value::String(text.to_string()))
}

fn check_input(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| super::wrong(op, argument, "text"))?;
    if text.len() > 64 * 1024 {
        return Err(bad_request("`input` is longer than 64 KB. Write it to a file instead."));
    }
    Ok(Value::String(text.to_string()))
}

fn check_file_text(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| super::wrong(op, argument, "text"))?;
    if text.len() > WRITE_MAX {
        return Err(bad_request(format!(
            "`text` is {} bytes, and `write_file` takes at most {} KB. Write the file in parts, or make it with a command.",
            text.len(),
            WRITE_MAX / 1024
        )));
    }
    if text.contains('\0') {
        return Err(bad_request("`text` holds a NUL character, which a text file does not."));
    }
    Ok(Value::String(text.to_string()))
}

fn check_sha256(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| super::wrong(op, argument, "64 hexadecimal digits"))?;
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(super::wrong(op, argument, "64 hexadecimal digits"));
    }
    Ok(Value::String(text.to_ascii_lowercase()))
}

fn number_in(
    op: &Op,
    argument: &Argument,
    value: &Value,
    most: u64,
) -> Result<Value, Failure> {
    match value.as_u64() {
        Some(number) if (1..=most).contains(&number) => Ok(value.clone()),
        _ => Err(super::wrong(op, argument, &format!("a whole number from 1 to {most}"))),
    }
}

fn check_from_line(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    number_in(op, argument, value, u64::MAX / 2)
}

fn check_lines(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    number_in(op, argument, value, 2_000)
}

/// The image a Containerfile starts from: a reference an engine takes.
fn check_image(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| super::wrong(op, argument, "an image name"))?;
    let fine = !text.is_empty()
        && text.len() <= 256
        && !text.starts_with('-')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"./:_@-".contains(&byte));
    if !fine {
        return Err(super::wrong(
            op,
            argument,
            "an image name such as ghcr.io/levitateos/acornoci@sha256:…",
        ));
    }
    Ok(Value::String(text.to_string()))
}

// ---------------------------------------------------- about the container

/// `/usr/lib/os-release`, else `/etc/os-release`.
pub fn os_release() -> BTreeMap<String, String> {
    let text = std::fs::read_to_string("/usr/lib/os-release")
        .or_else(|_| std::fs::read_to_string("/etc/os-release"))
        .unwrap_or_default();
    text.lines()
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| {
            (
                key.trim().to_string(),
                value.trim().trim_matches('"').trim_matches('\'').to_string(),
            )
        })
        .collect()
}

/// What the container is called in every answer and question: the host name,
/// as `mcp::system` says it.
pub fn container_name() -> String {
    crate::mcp::system().to_string()
}

/// The account's home.
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| user_info(euid()).map(|info| info.home))
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// Where a command starts when it is not told: `/work` if it exists, else the
/// home.
pub fn default_folder() -> PathBuf {
    let work = PathBuf::from("/work");
    if work.is_dir() {
        work
    } else {
        home_dir()
    }
}

fn account_name() -> String {
    user_info(euid())
        .map(|info| info.name)
        .unwrap_or_else(|| euid().to_string())
}

/// Whether `path` was given to the container from outside, and is not a folder
/// of the image: something is mounted there.
fn mounted(path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return false;
    };
    text.lines().any(|line| line.split(' ').nth(4).is_some_and(|at| Path::new(at) == path))
}

/// Whether this account can make a file in `folder`: `yes`, `read-only` when
/// nobody can, because it is mounted so, or `no`.
fn write_in(folder: &Path) -> &'static str {
    let Ok(folder) = CString::new(folder.as_os_str().as_bytes()) else {
        return "no";
    };
    if unsafe { libc::access(folder.as_ptr(), libc::W_OK | libc::X_OK) } == 0 {
        "yes"
    } else if std::io::Error::last_os_error().raw_os_error() == Some(libc::EROFS) {
        "read-only"
    } else {
        "no"
    }
}

fn free_bytes(path: &Path) -> Option<u64> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(path.as_ptr(), &mut stat) } == 0)
        .then(|| stat.f_bavail * stat.f_frsize)
}

#[derive(Debug)]
struct About {
    recipe: PathBuf,
}

impl Own for About {
    fn compose(&self, _ctx: &Ctx) -> Result<Value, Failure> {
        let release = os_release();
        let home = home_dir();
        let work = PathBuf::from("/work");
        let mut folders = Map::new();
        folders.insert("home".to_string(), json!(home));
        if work.is_dir() {
            folders.insert("work_mounted".to_string(), json!(mounted(&work)));
            folders.insert("work_write".to_string(), json!(write_in(&work)));
            folders.insert("work".to_string(), json!(work));
        }
        folders.insert(
            "programs".to_string(),
            json!(home.join(".local/share/recipe/profile/bin")),
        );
        if let Some(free) = free_bytes(&home) {
            folders.insert("free_bytes".to_string(), json!(free));
        }
        let going: Vec<Value> = run::list()
            .into_iter()
            .filter(|listed| listed.running)
            .take(10)
            .map(|listed| json!({"run": listed.record.id, "title": listed.record.title, "by": listed.record.by}))
            .collect();
        let system = release
            .get("PRETTY_NAME")
            .or_else(|| release.get("NAME"))
            .cloned()
            .unwrap_or_else(|| "Linux".to_string());
        Ok(json!({
            "name": container_name(),
            "system": system,
            "version": release.get("VERSION_ID").or_else(|| release.get("VERSION")).cloned().unwrap_or_default(),
            "account": {"name": account_name(), "uid": euid()},
            "folders": folders,
            "network": {"listening": listening()},
            "runs_under_way": going,
            "recipe": self.recipe,
        }))
    }
}

/// What listens for connections: addresses and ports from `/proc/net`.
fn listening() -> Vec<String> {
    let mut found = Vec::new();
    for (file, wide) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
        let Ok(text) = std::fs::read_to_string(file) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            // `0A` is LISTEN.
            if fields.len() < 4 || fields[3] != "0A" {
                continue;
            }
            let Some((address, port)) = fields[1].split_once(':') else {
                continue;
            };
            let Ok(port) = u16::from_str_radix(port, 16) else {
                continue;
            };
            let shown = if wide {
                if address.chars().all(|c| c == '0') {
                    "[::]".to_string()
                } else if address.eq_ignore_ascii_case("00000000000000000000000001000000") {
                    "[::1]".to_string()
                } else {
                    "[an IPv6 address]".to_string()
                }
            } else {
                match u32::from_str_radix(address, 16) {
                    // The kernel prints the bytes as they sit in memory.
                    Ok(number) => {
                        let bytes = number.to_le_bytes();
                        format!("{}.{}.{}.{}", bytes[0], bytes[1], bytes[2], bytes[3])
                    }
                    Err(_) => continue,
                }
            };
            found.push(format!("{shown}:{port}"));
        }
    }
    found.sort();
    found.dedup();
    found
}

// ---------------------------------------------------------------- processes

#[derive(Debug)]
struct Processes;

/// The most processes one answer lists.
const PROCESSES_SHOWN: usize = 100;

impl Own for Processes {
    fn compose(&self, _ctx: &Ctx) -> Result<Value, Failure> {
        let uptime = std::fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|text| text.split_whitespace().next().and_then(|n| n.parse::<f64>().ok()))
            .unwrap_or(0.0);
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as f64;
        let mut pids: Vec<u32> = std::fs::read_dir("/proc")
            .map_err(|error| failed(format!("The processes cannot be listed: {error}")))?
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .collect();
        // The newest first: what was just started is what is looked for.
        pids.sort_unstable_by(|a, b| b.cmp(a));
        let count = pids.len();
        let mut users: BTreeMap<u32, String> = BTreeMap::new();
        let mut listed = Vec::new();
        for pid in pids {
            if listed.len() == PROCESSES_SHOWN {
                break;
            }
            let base = PathBuf::from(format!("/proc/{pid}"));
            let Ok(stat) = std::fs::read_to_string(base.join("stat")) else {
                continue;
            };
            // `pid (name) S ppid …`: the name may hold spaces and brackets.
            let Some((_, rest)) = stat.rsplit_once(") ") else {
                continue;
            };
            let fields: Vec<&str> = rest.split_whitespace().collect();
            let state = fields.first().copied().unwrap_or("?");
            let parent: u32 = fields.get(1).and_then(|n| n.parse().ok()).unwrap_or(0);
            let started: f64 = fields.get(19).and_then(|n| n.parse().ok()).unwrap_or(0.0);
            let age = (uptime - started / ticks).max(0.0) as u64;
            let uid = std::os::unix::fs::MetadataExt::uid(&std::fs::metadata(&base).ok().unwrap_or_else(|| {
                std::fs::metadata("/proc").expect("/proc is there")
            }));
            let user = users
                .entry(uid)
                .or_insert_with(|| {
                    user_info(uid)
                        .map(|info| info.name)
                        .unwrap_or_else(|| uid.to_string())
                })
                .clone();
            let command = std::fs::read(base.join("cmdline"))
                .ok()
                .map(|bytes| {
                    let bytes: Vec<u8> = bytes.into_iter().take(4096).collect();
                    bytes
                        .split(|byte| *byte == 0)
                        .filter(|part| !part.is_empty())
                        .map(|part| String::from_utf8_lossy(part).into_owned())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| {
                    let name = stat
                        .split_once('(')
                        .and_then(|(_, after)| after.rsplit_once(')'))
                        .map_or("", |(name, _)| name);
                    format!("[{name}]")
                });
            listed.push(json!({
                "pid": pid,
                "parent": parent,
                "user": user,
                "state": state,
                "age_secs": age,
                "command": command,
            }));
        }
        let runs: Vec<Value> = run::list()
            .into_iter()
            .filter(|listed| listed.running)
            .map(|listed| json!({"run": listed.record.id, "title": listed.record.title, "by": listed.record.by}))
            .collect();
        Ok(json!({"count": count, "processes": listed, "runs": runs}))
    }
}

// -------------------------------------------------------------------- files

/// A descriptor, closed when dropped.
fn own_fd(fd: i32) -> OwnedFd {
    unsafe { OwnedFd::from_raw_fd(fd) }
}

/// What a path leads to, as it was when it was opened.
enum Found {
    /// A folder, opened for reading its names.
    Folder { fd: OwnedFd, at: PathBuf },
    /// A regular file, looked at and not yet opened to read.
    File { fd: OwnedFd, stat: libc::stat, at: PathBuf },
    /// A link: it is not followed.
    Link { at: PathBuf, leads_to: String },
    /// A device, a pipe or a socket: never opened.
    Other { at: PathBuf, what: &'static str },
}

fn errno() -> i32 {
    std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
}

/// The path as a list of names, from `/`. A relative path starts in the folder a
/// command starts in. `.` and `..` are settled in the words, which is sound
/// because no name on the way may be a link.
fn names_of(path: &str) -> Vec<std::ffi::OsString> {
    let full = if path == "~" || path.starts_with("~/") {
        home_dir().join(path.trim_start_matches('~').trim_start_matches('/'))
    } else if path.starts_with('/') {
        PathBuf::from(path)
    } else {
        default_folder().join(path)
    };
    let mut names: Vec<std::ffi::OsString> = Vec::new();
    for component in full.components() {
        match component {
            Component::Normal(name) => names.push(name.to_os_string()),
            Component::ParentDir => {
                names.pop();
            }
            _ => {}
        }
    }
    names
}

fn failure_of(errno: i32, at: &Path) -> Failure {
    let text = match errno {
        libc::ENOENT => format!("{} is not there.", at.display()),
        libc::ENOTDIR => format!("A part of {} is not a folder.", at.display()),
        libc::EACCES | libc::EPERM => format!(
            "The account {} may not open {}.",
            account_name(),
            at.display()
        ),
        libc::ELOOP => format!("{} is a link, and links are not followed here.", at.display()),
        other => format!(
            "{} cannot be opened: {}.",
            at.display(),
            std::io::Error::from_raw_os_error(other)
        ),
    };
    Failure::new(FailureKind::Failed, text)
}

/// Why no file can be made where `at` would be.
fn no_write(errno: i32, at: &Path) -> Failure {
    let folder = at.parent().unwrap_or(at).display();
    let why = match errno {
        libc::EACCES | libc::EPERM => format!("The account {} may not write in {folder}", account_name()),
        libc::EROFS => format!("{folder} is read-only here"),
        _ => return failure_of(errno, at),
    };
    let about_work = if at.starts_with("/work") {
        " `container` with `what` set to `about` says why, and what the person can do about it."
    } else {
        ""
    };
    Failure::new(
        FailureKind::Refused,
        format!("{why}. Nothing was written. Write in {} instead.{about_work}", home_dir().display()),
    )
}

fn stat_fd(fd: i32) -> Result<libc::stat, i32> {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut stat) } == 0 {
        Ok(stat)
    } else {
        Err(errno())
    }
}

fn leads_to(fd: i32) -> String {
    let mut buffer = vec![0u8; 4096];
    let length = unsafe {
        libc::readlinkat(fd, c"".as_ptr(), buffer.as_mut_ptr().cast(), buffer.len())
    };
    if length < 0 {
        return "somewhere that cannot be read".to_string();
    }
    String::from_utf8_lossy(&buffer[..length as usize]).into_owned()
}

fn kind_name(mode: u32) -> &'static str {
    match mode & libc::S_IFMT {
        libc::S_IFREG => "file",
        libc::S_IFDIR => "folder",
        libc::S_IFLNK => "link",
        libc::S_IFIFO => "pipe",
        libc::S_IFSOCK => "socket",
        libc::S_IFCHR | libc::S_IFBLK => "device",
        _ => "other",
    }
}

/// Walk to the path without following a link, and look at what is there.
fn open_path(path: &str) -> Result<Found, Failure> {
    let names = names_of(path);
    let root = unsafe {
        libc::open(
            c"/".as_ptr(),
            libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if root < 0 {
        return Err(failure_of(errno(), Path::new("/")));
    }
    let mut dir = own_fd(root);
    let mut walked = PathBuf::from("/");
    if names.is_empty() {
        return Ok(Found::Folder { fd: dir, at: walked });
    }
    for (index, name) in names.iter().enumerate() {
        let last = index + 1 == names.len();
        walked.push(name);
        let Ok(c_name) = CString::new(name.as_bytes()) else {
            return Err(bad_request("A name in the path holds a NUL character."));
        };
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                c_name.as_ptr(),
                libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(failure_of(errno(), &walked));
        }
        let fd = own_fd(fd);
        let stat = stat_fd(fd.as_raw_fd()).map_err(|error| failure_of(error, &walked))?;
        let mode = stat.st_mode;
        if mode & libc::S_IFMT == libc::S_IFLNK {
            return Ok(Found::Link {
                leads_to: leads_to(fd.as_raw_fd()),
                at: walked,
            });
        }
        if !last {
            if mode & libc::S_IFMT != libc::S_IFDIR {
                return Err(Failure::new(
                    FailureKind::Failed,
                    format!("{} is not a folder.", walked.display()),
                ));
            }
            dir = fd;
            continue;
        }
        return Ok(match mode & libc::S_IFMT {
            libc::S_IFDIR => Found::Folder { fd, at: walked },
            libc::S_IFREG => Found::File { fd, stat, at: walked },
            _ => Found::Other {
                what: kind_name(mode),
                at: walked,
            },
        });
    }
    unreachable!("the loop ends at the last name")
}

/// A regular file opened for reading, through the descriptor that was looked at,
/// and looked at again: it must be the same regular file.
fn open_regular(fd: &OwnedFd, stat: &libc::stat, at: &Path) -> Result<File, Failure> {
    let proc_path = CString::new(format!("/proc/self/fd/{}", fd.as_raw_fd())).expect("digits");
    let opened = unsafe {
        libc::open(
            proc_path.as_ptr(),
            libc::O_RDONLY | libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )
    };
    if opened < 0 {
        return Err(failure_of(errno(), at));
    }
    let file = unsafe { File::from_raw_fd(opened) };
    let now = stat_fd(file.as_raw_fd()).map_err(|error| failure_of(error, at))?;
    if now.st_mode & libc::S_IFMT != libc::S_IFREG || now.st_ino != stat.st_ino || now.st_dev != stat.st_dev {
        return Err(Failure::new(
            FailureKind::Failed,
            format!("{} changed while it was being opened. Try again.", at.display()),
        ));
    }
    Ok(file)
}

fn link_answer(at: &Path, leads_to: &str) -> Value {
    json!({
        "kind": "link",
        "path": at,
        "leads_to": leads_to,
        "hint": "Links are not followed. Ask for the place it leads to if you want that.",
    })
}

/// The names of a folder with what each is, sorted, the first [`ENTRIES_SHOWN`].
fn list_folder(fd: &OwnedFd, at: &Path) -> Result<Value, Failure> {
    let reopened = unsafe {
        libc::openat(
            fd.as_raw_fd(),
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if reopened < 0 {
        return Err(failure_of(errno(), at));
    }
    let dir = unsafe { libc::fdopendir(reopened) };
    if dir.is_null() {
        let error = errno();
        unsafe { libc::close(reopened) };
        return Err(failure_of(error, at));
    }
    let mut names: Vec<Vec<u8>> = Vec::new();
    let mut too_many = false;
    loop {
        let entry = unsafe { libc::readdir(dir) };
        if entry.is_null() {
            break;
        }
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        if names.len() == ENTRIES_READ {
            too_many = true;
            break;
        }
        names.push(name.to_vec());
    }
    let dir_fd = unsafe { libc::dirfd(dir) };
    names.sort();
    let total = names.len();
    let mut entries = Vec::new();
    for name in names.iter().take(ENTRIES_SHOWN) {
        let Ok(c_name) = CString::new(name.clone()) else {
            continue;
        };
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        let shown = String::from_utf8_lossy(name).into_owned();
        if unsafe { libc::fstatat(dir_fd, c_name.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
            entries.push(json!({"name": shown, "kind": "unknown"}));
            continue;
        }
        let mut entry = Map::new();
        entry.insert("name".to_string(), json!(shown));
        entry.insert("kind".to_string(), json!(kind_name(stat.st_mode)));
        // When it last changed, in Unix seconds.
        entry.insert("mtime".to_string(), json!(stat.st_mtime));
        match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG => {
                entry.insert("size".to_string(), json!(stat.st_size));
            }
            libc::S_IFLNK => {
                let link = unsafe {
                    libc::openat(dir_fd, c_name.as_ptr(), libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                };
                if link >= 0 {
                    let link = own_fd(link);
                    entry.insert("leads_to".to_string(), json!(leads_to(link.as_raw_fd())));
                }
            }
            _ => {}
        }
        entries.push(Value::Object(entry));
    }
    unsafe { libc::closedir(dir) };
    let mut answer = json!({"kind": "folder", "path": at, "count": total, "entries": entries});
    if total > ENTRIES_SHOWN || too_many {
        let left = total.saturating_sub(ENTRIES_SHOWN);
        answer["more"] = json!({
            "left": left,
            "at_least": too_many,
            "hint": "Only the first names are listed. Look into a folder you want, or use `run_command` with find or ls."
        });
    }
    Ok(answer)
}

#[derive(Debug)]
struct Look {
    path: String,
    from_line: u64,
    lines: usize,
    folder_only: bool,
}

impl Own for Look {
    fn compose(&self, _ctx: &Ctx) -> Result<Value, Failure> {
        match open_path(&self.path)? {
            Found::Link { at, leads_to } => Ok(link_answer(&at, &leads_to)),
            Found::Other { at, what } => Ok(json!({
                "kind": "other",
                "path": at,
                "what": what,
                "hint": format!("This is a {what}. It is not opened here."),
            })),
            Found::Folder { fd, at } => list_folder(&fd, &at),
            Found::File { fd, stat, at } => {
                if self.folder_only {
                    return Err(bad_request(format!("{} is a file, not a folder.", at.display())));
                }
                let file = open_regular(&fd, &stat, &at)?;
                read_text(file, &stat, &at, self.from_line, self.lines)
            }
        }
    }
}

/// A file's text from line `from`, at most `count` lines and [`SHOWN_MAX`] bytes.
fn read_text(
    mut file: File,
    stat: &libc::stat,
    at: &Path,
    from: u64,
    count: usize,
) -> Result<Value, Failure> {
    let size = stat.st_size.max(0) as u64;
    let mut head = Vec::new();
    let mut hash = None;
    let bytes: Option<Vec<u8>> = if size <= HASH_MAX {
        let mut all = Vec::with_capacity(size as usize);
        (&mut file)
            .take(HASH_MAX + 1)
            .read_to_end(&mut all)
            .map_err(|error| failed(format!("{} cannot be read: {error}", at.display())))?;
        hash = Some(sha256_hex(&all));
        Some(all)
    } else {
        None
    };
    // Binary: a NUL in the first 8 KiB.
    let sample: &[u8] = match &bytes {
        Some(all) => &all[..all.len().min(8192)],
        None => {
            (&mut file)
                .take(8192)
                .read_to_end(&mut head)
                .map_err(|error| failed(format!("{} cannot be read: {error}", at.display())))?;
            &head
        }
    };
    if sample.contains(&0) {
        return Ok(json!({
            "kind": "file", "path": at, "size": size, "binary": true,
            "sha256": hash,
            "hint": "This is not a text file, so it is not shown. Use `run_command` with file, strings or xxd to look into it.",
        }));
    }
    // The text, line by line.
    let mut text = String::new();
    let mut shown = 0usize;
    let mut number = 1u64;
    let mut next: Option<u64> = None;
    let mut scanned = 0u64;
    let take_line = |line: &[u8], number: u64, text: &mut String, shown: &mut usize| -> bool {
        if number < from {
            return true;
        }
        let mut one = String::from_utf8_lossy(line).trim_end_matches(['\n', '\r']).to_string();
        if one.chars().count() > LINE_MAX {
            one = one.chars().take(LINE_MAX).collect::<String>() + "… (the line goes on)";
        }
        if *shown >= count || text.len() + one.len() + 1 > SHOWN_MAX {
            return false;
        }
        text.push_str(&one);
        text.push('\n');
        *shown += 1;
        true
    };
    match &bytes {
        Some(all) => {
            for line in all.split_inclusive(|byte| *byte == b'\n') {
                if !take_line(line, number, &mut text, &mut shown) {
                    next = Some(number);
                    break;
                }
                number += 1;
            }
        }
        None => {
            // Too big to take whole: the start is read again from the top.
            use std::io::{BufRead, Seek, SeekFrom};
            file.seek(SeekFrom::Start(0))
                .map_err(|error| failed(format!("{} cannot be read: {error}", at.display())))?;
            let mut reader = std::io::BufReader::new(file);
            let mut line = Vec::new();
            loop {
                line.clear();
                let read = reader
                    .by_ref()
                    .take(LINE_MAX as u64 * 4)
                    .read_until(b'\n', &mut line)
                    .map_err(|error| failed(format!("{} cannot be read: {error}", at.display())))?;
                if read == 0 {
                    break;
                }
                scanned += read as u64;
                if !take_line(&line, number, &mut text, &mut shown) {
                    next = Some(number);
                    break;
                }
                // The rest of a long line is the same line.
                while !line.ends_with(b"\n") && scanned <= SCAN_MAX {
                    line.clear();
                    let read = reader
                        .by_ref()
                        .take(LINE_MAX as u64 * 4)
                        .read_until(b'\n', &mut line)
                        .map_err(|error| failed(format!("{} cannot be read: {error}", at.display())))?;
                    if read == 0 {
                        break;
                    }
                    scanned += read as u64;
                }
                number += 1;
                if scanned > SCAN_MAX {
                    next = Some(number);
                    break;
                }
            }
        }
    }
    let mut answer = json!({
        "kind": "file", "path": at, "size": size,
        "from_line": from, "lines": shown, "text": text,
    });
    if let Some(hash) = hash {
        answer["sha256"] = json!(hash);
    }
    if let Some(next) = next {
        answer["more"] = json!({"from_line": next});
    }
    Ok(answer)
}

// ------------------------------------------------------------------ writing

#[derive(Clone)]
struct Write {
    path: String,
    text: String,
    expect: Option<String>,
}

impl fmt::Debug for Write {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Write {{ path: {:?}, {} bytes }}", self.path, self.text.len())
    }
}

/// What a file write would do, found out without changing anything.
pub struct WritePlan {
    /// Where it goes.
    pub at: PathBuf,
    /// The `sha256` of the file that is there and would be replaced.
    pub replaces: Option<String>,
}

/// The folder a path lies in, opened without following a link, and the name.
fn open_parent(path: &str) -> Result<(OwnedFd, std::ffi::OsString, PathBuf), Failure> {
    let mut names = names_of(path);
    let Some(name) = names.pop() else {
        return Err(bad_request("`/` is a folder, not a file."));
    };
    let parent: PathBuf = PathBuf::from("/").join(names.iter().collect::<PathBuf>());
    let parent_text = parent.to_string_lossy().into_owned();
    match open_path(&parent_text)? {
        Found::Folder { fd, at } => Ok((fd, name.clone(), at.join(name))),
        Found::Link { at, .. } => Err(Failure::new(
            FailureKind::Refused,
            format!(
                "{} is a link. Nothing is written through a link: name the place it leads to if you mean that one.",
                at.display()
            ),
        )),
        Found::File { at, .. } | Found::Other { at, .. } => Err(Failure::new(
            FailureKind::Failed,
            format!("{} is not a folder.", at.display()),
        )),
    }
}

fn name_c(name: &OsStr) -> Result<CString, Failure> {
    CString::new(name.as_bytes()).map_err(|_| bad_request("The file's name holds a NUL character."))
}

/// What is at the name now, without following a link: None when nothing is.
fn stat_at(dir: &OwnedFd, name: &CString) -> Option<libc::stat> {
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    (unsafe { libc::fstatat(dir.as_raw_fd(), name.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW) } == 0)
        .then_some(stat)
}

/// Check, as far as can be told beforehand, that a write may be made, and what
/// it would replace. Nothing is changed. Called before the person is asked, so
/// that no question is asked for a write that would be refused.
pub fn write_plan(path: &str, expect: Option<&str>) -> Result<WritePlan, Failure> {
    let (dir, name, at) = open_parent(path)?;
    if unsafe { libc::faccessat(dir.as_raw_fd(), c".".as_ptr(), libc::W_OK | libc::X_OK, 0) } != 0 {
        return Err(no_write(errno(), &at));
    }
    let c_name = name_c(&name)?;
    let Some(stat) = stat_at(&dir, &c_name) else {
        return Ok(WritePlan { at, replaces: None });
    };
    match stat.st_mode & libc::S_IFMT {
        libc::S_IFREG => {}
        libc::S_IFLNK => {
            return Err(Failure::new(
                FailureKind::Refused,
                format!(
                    "{} is a link. Nothing is written through a link: name the place it leads to if you mean that one.",
                    at.display()
                ),
            ));
        }
        other => {
            return Err(Failure::new(
                FailureKind::Refused,
                format!("{} is a {}, not a file. Nothing was written.", at.display(), kind_name(other)),
            ))
        }
    }
    let current = hash_existing(&dir, &c_name, &at)?;
    match expect {
        None => Err(Failure::new(
            FailureKind::Refused,
            format!(
                "{} is already there (sha256 {current}). A file is only replaced when you say which one you saw: read it with `read_file`, and send its `sha256` as `expect_sha256`. Or write to another name.",
                at.display()
            ),
        )),
        Some(expected) if expected != current => Err(Failure::new(
            FailureKind::Refused,
            format!(
                "{} is not the file you saw: its sha256 is {current}, not {expected}. It was changed after you read it. Read it again, then write.",
                at.display()
            ),
        )),
        Some(_) => Ok(WritePlan {
            at,
            replaces: Some(current),
        }),
    }
}

/// The `sha256` of the regular file at a name, read through a descriptor that
/// was looked at.
fn hash_existing(dir: &OwnedFd, name: &CString, at: &Path) -> Result<String, Failure> {
    let fd = unsafe {
        libc::openat(dir.as_raw_fd(), name.as_ptr(), libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC)
    };
    if fd < 0 {
        return Err(failure_of(errno(), at));
    }
    let fd = own_fd(fd);
    let stat = stat_fd(fd.as_raw_fd()).map_err(|error| failure_of(error, at))?;
    if stat.st_mode & libc::S_IFMT != libc::S_IFREG {
        return Err(Failure::new(
            FailureKind::Refused,
            format!("{} is not a regular file. Nothing was written.", at.display()),
        ));
    }
    if stat.st_size as u64 > HASH_MAX {
        return Err(Failure::new(
            FailureKind::Refused,
            format!(
                "{} is larger than {} MiB, too big to check before it is replaced. Write to another name.",
                at.display(),
                HASH_MAX / (1024 * 1024)
            ),
        ));
    }
    let mut file = open_regular(&fd, &stat, at)?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(HASH_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| failed(format!("{} cannot be read: {error}", at.display())))?;
    Ok(sha256_hex(&bytes))
}

impl Own for Write {
    fn compose(&self, _ctx: &Ctx) -> Result<Value, Failure> {
        let plan = write_plan(&self.path, self.expect.as_deref())?;
        let (dir, name, at) = open_parent(&self.path)?;
        let c_name = name_c(&name)?;
        let before = stat_at(&dir, &c_name);
        let replaced = plan.replaces.is_some();
        let mode = before.map_or(0o644, |stat| stat.st_mode & 0o7777);
        // The new file is made beside the old one, with a name nobody has.
        let mut name_bytes = name.as_bytes().to_vec();
        name_bytes.truncate(120);
        let suffix = run::random_hex(6).map_err(|error| failed(format!("No random number was available: {error}")))?;
        let temporary = {
            let mut bytes = b".".to_vec();
            bytes.extend_from_slice(&name_bytes);
            bytes.extend_from_slice(format!(".recmcp-{suffix}.tmp").as_bytes());
            CString::from_vec_unchecked_or_err(bytes)?
        };
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                temporary.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(no_write(errno(), &at));
        }
        let mut file = unsafe { File::from_raw_fd(fd) };
        let unlink = |dir: &OwnedFd| unsafe {
            libc::unlinkat(dir.as_raw_fd(), temporary.as_ptr(), 0);
        };
        let written = file
            .write_all(self.text.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|error| failed(format!("{} could not be written: {error}", at.display())));
        if let Err(failure) = written {
            unlink(&dir);
            return Err(failure);
        }
        unsafe { libc::fchmod(file.as_raw_fd(), mode) };
        drop(file);
        // What was there must still be what was checked.
        let after = stat_at(&dir, &c_name);
        let same = match (&before, &after) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                a.st_ino == b.st_ino && a.st_dev == b.st_dev && a.st_size == b.st_size && a.st_mtime == b.st_mtime && a.st_mtime_nsec == b.st_mtime_nsec
            }
            _ => false,
        };
        if !same {
            unlink(&dir);
            return Err(Failure::new(
                FailureKind::Refused,
                format!("{} was changed by something else while it was being written. Nothing was written. Read it again, then write.", at.display()),
            ));
        }
        let rename = || unsafe { libc::renameat(dir.as_raw_fd(), temporary.as_ptr(), dir.as_raw_fd(), c_name.as_ptr()) };
        let done = if replaced {
            rename()
        } else {
            // Not over a file that appeared meanwhile.
            let done = unsafe {
                libc::syscall(
                    libc::SYS_renameat2,
                    dir.as_raw_fd(),
                    temporary.as_ptr(),
                    dir.as_raw_fd(),
                    c_name.as_ptr(),
                    libc::RENAME_NOREPLACE,
                ) as i32
            };
            // Some file systems, such as network and Windows drives, take no
            // flag for a rename. There, look once more and then rename.
            if done != 0 && matches!(errno(), libc::EINVAL | libc::ENOSYS) && stat_at(&dir, &c_name).is_none() {
                rename()
            } else {
                done
            }
        };
        if done != 0 {
            let error = errno();
            unlink(&dir);
            return Err(failure_of(error, &at));
        }
        Ok(json!({
            "path": at,
            "bytes": self.text.len(),
            "sha256": sha256_hex(self.text.as_bytes()),
            "replaced": replaced,
        }))
    }
}

trait FromVecOrErr {
    fn from_vec_unchecked_or_err(bytes: Vec<u8>) -> Result<CString, Failure>;
}

impl FromVecOrErr for CString {
    fn from_vec_unchecked_or_err(bytes: Vec<u8>) -> Result<CString, Failure> {
        CString::new(bytes).map_err(|_| bad_request("The file's name holds a NUL character."))
    }
}

// ----------------------------------------------------------- the Containerfile

#[derive(Debug)]
struct Containerfile {
    recipe: PathBuf,
    store: Option<PathBuf>,
    names: Vec<String>,
    from: Option<String>,
}

/// A name that may stand in a `RUN` line: Recipe's own form.
fn plain_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && !text.starts_with('-')
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte))
}

/// A version for a comment: letters, digits and a few marks, nothing else.
fn safe_version(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_alphanumeric() || "._-+~".contains(*c))
        .take(60)
        .collect()
}

impl Own for Containerfile {
    fn compose(&self, ctx: &Ctx) -> Result<Value, Failure> {
        let program = self.recipe.display().to_string();
        let with_store = |mut words: Vec<String>| {
            if let Some(store) = &self.store {
                words.push("--package-root".to_string());
                words.push(store.display().to_string());
            }
            words
        };
        let installed = ctx.run_words(&with_store(vec![program.clone(), "installed".into(), "--json".into()]))?;
        let installed: Value = serde_json::from_str(installed.stdout.trim())
            .map_err(|_| failed("`recipe installed --json` gave no answer this program can read."))?;
        // What waits for a look: updates that ask for more.
        let updates = ctx
            .run_words(&[program, "updates".into(), "--json".into()])
            .ok()
            .and_then(|out| serde_json::from_str::<Value>(out.stdout.trim()).ok())
            .unwrap_or(Value::Null);
        let mut waiting: BTreeMap<String, String> = BTreeMap::new();
        for update in updates["updates"].as_array().into_iter().flatten() {
            let name = update["name"].as_str().unwrap_or_default().to_string();
            let asks = update["changes"].as_array().is_some_and(|changes| !changes.is_empty())
                || update["changes_known"].as_bool() == Some(false);
            if asks {
                waiting.insert(name, "an update of it asks for more than the version installed here".to_string());
            }
        }
        let mut programs: Vec<(String, String, Option<String>)> = Vec::new();
        let mut left_out: Vec<Value> = Vec::new();
        let mut unproven: Vec<String> = Vec::new();
        for package in installed["packages"].as_array().into_iter().flatten() {
            let name = package["name"].as_str().unwrap_or_default();
            let version = safe_version(package["version"].as_str().unwrap_or_default());
            if !self.names.is_empty() && !self.names.iter().any(|wanted| wanted.rsplit(':').next() == Some(name)) {
                continue;
            }
            if !plain_name(name) {
                left_out.push(json!({"name": "a program whose name is not one Recipe's commands take", "why": "it is not written into the file"}));
                continue;
            }
            if let Some(why) = waiting.get(name) {
                left_out.push(json!({"name": name, "why": format!("{why}; look at it first (read_recipe, then update)")}));
                continue;
            }
            // Which source it came from: only a remote source other than the
            // default can be named again in a new image.
            let source = package["source"].as_str().filter(|source| plain_name(source));
            if package["source"].is_null() {
                unproven.push(format!(
                    "{name} was installed from a folder, which the new image does not have. Its line installs the recipe of that name from the sources of the new image, if one has it, and that may be another one."
                ));
            }
            programs.push((name.to_string(), version, source.map(str::to_string)));
        }
        for wanted in &self.names {
            let name = wanted.rsplit(':').next().unwrap_or(wanted);
            if !installed["packages"].as_array().into_iter().flatten().any(|package| package["name"].as_str() == Some(name)) {
                left_out.push(json!({"name": wanted, "why": "it is not installed here"}));
            }
        }
        programs.sort();
        let release = os_release();
        let from = match &self.from {
            Some(image) => image.clone(),
            None => match containerenv("image") {
                Some(image) => image,
                None => {
                    unproven.push(
                        "The image this container runs from is not known inside the container, so FROM names it by its version tag. Name it exactly (a digest is best) with `from`.".to_string(),
                    );
                    format!(
                        "ghcr.io/levitateos/acornoci:{}",
                        release.get("VERSION_ID").cloned().unwrap_or_else(|| "latest".to_string())
                    )
                }
            },
        };
        let name = container_name();
        // A source the new image does not have is added there first.
        let mut adding = Vec::new();
        if programs.iter().any(|(_, _, source)| source.as_deref().is_some_and(|source| source != "levitate")) {
            let sources = ctx
                .run_words(&with_store(vec![self.recipe.display().to_string(), "source".into(), "list".into(), "--json".into()]))
                .ok()
                .and_then(|out| serde_json::from_str::<Value>(out.stdout.trim()).ok())
                .unwrap_or(Value::Null);
            for wanted in programs.iter().filter_map(|(_, _, source)| source.as_deref()).filter(|source| *source != "levitate").collect::<BTreeSet<_>>() {
                let found = sources["sources"].as_array().into_iter().flatten().find(|source| source["name"].as_str() == Some(wanted));
                let one = |key: &str| {
                    found
                        .and_then(|source| source[key].as_str())
                        .filter(|text| !text.starts_with('-') && text.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"./:_-{}".contains(&byte)))
                };
                match (one("files"), one("branch")) {
                    (Some(files), Some(branch)) => adding.push(format!("RUN recipe source add '{files}' --branch {branch}\n")),
                    _ => unproven.push(format!(
                        "The source {wanted} is not in a new image, and this program cannot say how to add it there. Add a line `RUN recipe source add ADDRESS` before the programs from it."
                    )),
                }
            }
        }
        let mut text = format!(
            "# Made by recmcp from the container {} on {}.\nFROM {from}\nUSER acorn\n# Versions are those of the source on the day of the build, not fixed ones.\n",
            first_line(&name, 60),
            today()
        );
        text.extend(adding);
        let width = programs.iter().map(|(name, _, _)| name.len()).max().unwrap_or(0);
        for (program, version, source) in &programs {
            let target = match source {
                Some(source) if source != "levitate" => format!("{source}:{program}"),
                _ => program.clone(),
            };
            let line = format!("RUN recipe install {target}");
            let pad = " ".repeat((width + 1 + 20usize).saturating_sub(line.len()).max(1));
            text.push_str(&format!("{line}{pad}# {version} here\n"));
        }
        text.push_str("USER root\n");
        unproven.push("Files in the home of acorn and in /work, and what commands changed, are not in it.".to_string());
        unproven.push(
            "For an exact copy with everything in it: docker commit CONTAINER IMAGE (the volume is not in that copy).".to_string(),
        );
        Ok(json!({
            "text": text,
            "build_command": "docker build -t my-tools -f Containerfile .",
            "programs": programs.iter().map(|(name, version, _)| json!({"name": name, "version": version})).collect::<Vec<_>>(),
            "left_out": left_out,
            "unproven": unproven,
        }))
    }
}

/// A value of `/run/.containerenv`, which Podman writes.
fn containerenv(key: &str) -> Option<String> {
    let text = std::fs::read_to_string("/run/.containerenv").ok()?;
    let value = text
        .lines()
        .find_map(|line| line.strip_prefix(&format!("{key}=")))?
        .trim()
        .trim_matches('"')
        .to_string();
    (!value.is_empty()).then_some(value)
}

/// Today as `14 December 2026`.
fn today() -> String {
    let days = (run::unix_secs() / 86_400) as i64;
    // Days since 1970 to a civil date (Howard Hinnant's method).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ];
    format!("{day} {} {year}", MONTHS[(month - 1) as usize])
}

/// The SHA-256 of some bytes, as 64 lowercase hexadecimal digits.
pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}
