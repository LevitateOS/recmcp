//! The extension `io.modelcontextprotocol/events` (beta): what happens on this
//! computer, told to a host that asked for it, so that an agent need not look
//! again and again. Only with the feature `system`, and only for 2026-07-28.
//!
//! | Event | Where it comes from | A place to go on from |
//! | --- | --- | --- |
//! | `release_available` | the file the daily check writes | the release's serial |
//! | `service_failed` | systemd's own entries in the system log | the time in the log |
//! | the same on OpenRC | its state in `/run/openrc`, and `rc-status` | none |
//! | `root_fell_back` | the file recab writes then, and with systemd also recab's entries in the system log, for an older recab | the time |
//! | `disk_nearly_full` | the file systems | none |
//!
//! Each stream has a thread that sleeps until its source changes: the log and
//! the files wake it. Only the disks have nothing that says they fill up, so
//! they are looked at once a minute, with one system call for each, and
//! nothing on OpenRC says that a service's program is gone, so `rc-status` looks
//! once a minute. Without a stream there is no thread, no file open and no
//! program running.
//!
//! The log of an OpenRC system is no source of any event: anybody can write
//! there under any name.
//!
//! The tool `system` says what is so now, and this says when it began. Both
//! ask the same functions what a newer release, a failed service and a nearly
//! full disk are. What held already when the stream was opened is not told, and
//! what still holds is not told twice.
//!
//! `recmcp events` prints the same events from the same sources as JSON lines,
//! without MCP and without a stream: for recagent, which runs it as a child.
//! Unlike a stream, it first tells what holds already.
//!
//! An event is names, numbers and times from fixed fields, checked, and never a
//! text out of the log: anybody may write there, and the agent that reads this
//! may have no person beside it. It has no rights of its own either: whoever
//! gets one may do what this account's agent may do at any time.

use crate::account::{euid, user_info};
use crate::disks::{Disks, Full};
use crate::grant::{self, Roots};
use crate::host::{self, as_admin, Init};
use crate::mcp::Wrong;
use crate::openrc;
use crate::ops::journal;
use crate::ops::system::{
    crashed_now, failed_on_openrc, failed_units, unit_name, Programs, FAILED_SERVICES, OPS,
};
use crate::ops::{self, Context, Ctx, Read};
use crate::run::{unix_secs, utc};
use crate::syslog::started_at;
use crate::tools;
use crate::wire::{By, Failure};
use crate::Surface;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The extension's name.
pub(crate) const KEY: &str = "io.modelcontextprotocol/events";
/// Which stream a message belongs to: the id of the request that opened it.
pub(crate) const STREAM_KEY: &str = "io.modelcontextprotocol/subscriptionId";

/// How many streams may be open. They are not counted among the calls.
const MOST_STREAMS: usize = 32;
/// How long a stream may be silent, when the host names no time, and the
/// bounds for the time it names.
const HEARTBEAT: u64 = 30_000;
const HEARTBEATS: std::ops::RangeInclusive<u64> = 1_000..=300_000;

const BAD_PARAMETERS: i64 = -32602;
const NOT_A_REQUEST: i64 = -32600;
const INTERNAL: i64 = -32603;
const NO_SUCH_EVENT: i64 = -32023;
const FORBIDDEN: i64 = -32024;
const TOO_MANY: i64 = -32025;

// ----------------------------------------------------------------- the streams

/// The streams that are open, by the id of their request.
#[derive(Default)]
pub(crate) struct Streams(Mutex<HashMap<String, Arc<Open>>>);

/// One open stream, for whoever wants it to end.
pub(crate) struct Open {
    ended: AtomicBool,
    /// Wakes the stream's thread.
    wake: OwnedFd,
}

impl Open {
    pub(crate) fn ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
        let one = 1u64.to_ne_bytes();
        unsafe { libc::write(self.wake.as_raw_fd(), one.as_ptr().cast(), one.len()) };
    }
}

impl Streams {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<Open>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn open(&self, id: &Value) -> Result<Arc<Open>, Wrong> {
        let mut streams = self.lock();
        if streams.contains_key(&id.to_string()) {
            return Err(Wrong::new(
                NOT_A_REQUEST,
                "A stream with this id is still open.",
            ));
        }
        if streams.len() >= MOST_STREAMS {
            return Err(Wrong {
                code: TOO_MANY,
                text: format!("{MOST_STREAMS} event streams are open. Close one of them first."),
                data: Some(json!({ "limit": "subscriptions", "max": MOST_STREAMS })),
            });
        }
        let wake = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if wake < 0 {
            return Err(Wrong::new(INTERNAL, "The stream could not start."));
        }
        let open = Arc::new(Open {
            ended: AtomicBool::new(false),
            wake: unsafe { OwnedFd::from_raw_fd(wake) },
        });
        streams.insert(id.to_string(), open.clone());
        Ok(open)
    }

    /// The host took the request back.
    pub(crate) fn end(&self, id: &Value) {
        if let Some(open) = self.lock().get(&id.to_string()) {
            open.end();
        }
    }

    /// The host is gone.
    pub(crate) fn end_all(&self) {
        self.lock().values().for_each(|open| open.end());
    }

    /// A stream's thread is done.
    pub(crate) fn close(&self, id: &Value) {
        self.lock().remove(&id.to_string());
    }

    pub(crate) fn none_open(&self) -> bool {
        self.lock().is_empty()
    }
}

// ------------------------------------------------------------------- the types

const RELEASE: &str = "release_available";
const FELL_BACK: &str = "root_fell_back";
const SERVICE: &str = "service_failed";
const DISK: &str = "disk_nearly_full";
const LOG_FLOOD: &str = "log_flood";
const LOG_NEW_ERROR: &str = "log_new_error";

/// `events/list`: what this computer can tell. Without systemd and OpenRC nothing
/// says that a service failed, and a system with one root has none to go back to.
///
/// The schemas are kept plain: OpenCode drops an event without a word to the
/// agent when a schema has a `pattern` it cannot check.
pub(crate) fn list(context: &Context) -> Value {
    let nothing = json!({ "type": "object", "properties": {}, "additionalProperties": false });
    let mut events = vec![json!({
        "name": RELEASE,
        "title": "A newer release is known",
        "description": "The daily check of this computer found a release newer than the installed one. `system` with `part` `release` says what it brings, and whether an update is unfinished or a restart is due; with a grant, `prepare_root` with `what` `update` installs it into the spare root.",
        "delivery": ["push"],
        "inputSchema": nothing,
        "payloadSchema": payload(json!({
            "version": { "type": "string", "description": "The newer release." },
            "serial": { "type": "integer", "description": "Its number: the larger one is the newer." },
            "installed_serial": { "type": "integer", "description": "The number of the installed release; 0 when it is not known." },
            "checked_at": { "type": "string", "description": "When the check was made." },
        }), &["version", "serial", "installed_serial"]),
    })];
    let openrc = host::init() == Init::Openrc;
    if openrc || has_log(context) {
        events.push(json!({
            "name": SERVICE,
            "title": "A service failed",
            "description": if openrc {
                "A service of the system did not start, or its program is gone though nobody stopped it. `logs` with `service` may say why. A failure is told once, and again only after the service was up in between."
            } else {
                "A service of the system ended in failure and systemd does not start it again by itself. `logs` with `service` says why. A service that keeps failing is told once, and again only after it ran for a minute or ended well."
            },
            "delivery": ["push"],
            "inputSchema": {
                "type": "object",
                "properties": {
                    "service": { "type": "string", "minLength": 1, "maxLength": 256, "description": "Only this service, such as `sshd`. Without it, every service." },
                },
                "additionalProperties": false,
            },
            "payloadSchema": payload(json!({
                "service": { "type": "string", "description": "The service, as `logs` and `system` name it." },
                "result": { "type": "string", "description": if openrc {
                    "`start-failed`: it did not start. `crashed`: its program is gone though nobody stopped it."
                } else {
                    "How it ended, in systemd's word: `exit-code`, `signal`, `timeout`, `oom-kill` and others."
                } },
                "failed_at": if openrc {
                    json!({ "type": "string", "description": "When it was seen. A program that is gone is seen within about a minute." })
                } else {
                    json!({ "type": "string" })
                },
            }), &["service", "result", "failed_at"]),
        }));
        if grant::roots() == Ok(Roots::Two) {
            events.push(json!({
                "name": FELL_BACK,
                "title": "A root did not start well",
                "description": "The computer started into a root that was not the boot default, it did not start well, and recab goes back to the other root. `system` with `part` `roots` says what runs now, and `logs` with `service` `recab-started` what recab found.",
                "delivery": ["push"],
                "inputSchema": nothing,
                "payloadSchema": payload(json!({
                    "root": { "type": "string", "enum": ["A", "B"], "description": "The root that did not start well." },
                    "back_to": { "type": "string", "enum": ["A", "B"], "description": "The root recab goes back to; left out when the computer starts something else." },
                    "how": { "type": "string", "enum": ["restarted", "next_start"], "description": "`restarted`: the start did not finish, and the computer restarted into the other root at once. `next_start`: it finished, but a service failed that works on the other root; this root runs until the next start, which goes back." },
                    "found_at": { "type": "string" },
                }), &["root", "how", "found_at"]),
            }));
        }
    }
    events.push(json!({
        "name": DISK,
        "title": "A disk is nearly full",
        "description": "A file system of this computer passed 90% full. Told once, and again only after it was below 88%. One that is nearly full already is not told: `system` lists it. Network folders and removable disks are left out.",
        "delivery": ["push"],
        "inputSchema": nothing,
        "payloadSchema": payload(json!({
            "mount": { "type": "string", "description": "Where it is mounted." },
            "percent": { "type": "integer" },
            "size_bytes": { "type": "integer" },
            "free_bytes": { "type": "integer" },
        }), &["mount", "percent", "size_bytes", "free_bytes"]),
    }));
    if !openrc && has_log(context) {
        events.push(json!({
            "name": LOG_FLOOD,
            "title": "A program is flooding the log",
            "description": "One sender wrote more than 1,000 log lines in a minute for three minutes in a row. No log text is included; use `logs` with `service` or `view` `kept` to inspect.",
            "delivery": ["push"],
            "inputSchema": nothing,
            "payloadSchema": payload(json!({
                "sender": { "type": "string", "description": "Verified sender from journald." },
                "lines_per_minute": { "type": "integer", "description": "Average lines per minute in the flooding window." },
                "found_at": { "type": "string" },
            }), &["sender", "lines_per_minute", "found_at"]),
        }));
        events.push(json!({
            "name": LOG_NEW_ERROR,
            "title": "A new error appeared in the log",
            "description": "A message kind with importance 0 to 3 that was not seen before in the log appeared. Told once per start of the computer. No log text is included; call `logs(view=\"lines\", kind=ID)` to read it.",
            "delivery": ["push"],
            "inputSchema": nothing,
            "payloadSchema": payload(json!({
                "sender": { "type": "string", "description": "Verified sender from journald." },
                "importance": { "type": "integer", "description": "Syslog importance from 0 (emergency) to 3 (error)." },
                "id": { "type": "string", "description": "8-character kind id for `logs(view=\"lines\", kind=ID)`." },
                "found_at": { "type": "string" },
            }), &["sender", "importance", "id", "found_at"]),
        }));
    }
    json!({ "events": events })
}

fn payload(properties: Value, required: &[&str]) -> Value {
    json!({ "type": "object", "properties": properties, "required": required })
}

fn journalctl(context: &Context) -> PathBuf {
    context
        .named("JOURNALCTL")
        .unwrap_or_else(|| PathBuf::from(ops::tool("journalctl")))
}

fn systemctl(context: &Context) -> PathBuf {
    context
        .named("SYSTEMCTL")
        .unwrap_or_else(|| PathBuf::from(ops::tool("systemctl")))
}

fn has_log(context: &Context) -> bool {
    journalctl(context).exists() && systemctl(context).exists()
}

enum What {
    Release,
    FellBack,
    Service(Option<String>),
    Disk,
    LogFlood,
    LogNewError,
}

/// What `events/stream` asks for, checked.
pub(crate) struct Asked {
    name: &'static str,
    what: What,
    cursor: Option<String>,
    /// Nothing older than this is told.
    max_age: Option<Duration>,
    heartbeat: Duration,
    context: Context,
}

impl Asked {
    pub(crate) fn read(params: &Map<String, Value>, context: &Context) -> Result<Asked, Wrong> {
        let bad = |text: &str| Wrong::new(BAD_PARAMETERS, text);
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| bad("`name` must be text."))?;
        // What is not in the list is not there.
        let offered = list(context)["events"]
            .as_array()
            .is_some_and(|events| events.iter().any(|event| event["name"] == name));
        let name = [RELEASE, FELL_BACK, SERVICE, DISK, LOG_FLOOD, LOG_NEW_ERROR]
            .into_iter()
            .find(|known| offered && *known == name)
            .ok_or_else(|| Wrong {
                code: NO_SUCH_EVENT,
                text: "There is no event of that name here. `events/list` names them.".to_string(),
                data: Some(json!({ "kind": "event" })),
            })?;
        let none = Map::new();
        let arguments = match params.get("arguments") {
            None | Some(Value::Null) => &none,
            Some(Value::Object(arguments)) => arguments,
            Some(_) => return Err(bad("`arguments` must be an object.")),
        };
        let mut service = None;
        for (key, value) in arguments {
            if name != SERVICE || key != "service" {
                return Err(bad(
                    "That event takes no such argument. `events/list` says what it takes.",
                ));
            }
            let named = value
                .as_str()
                .filter(|named| unit_name(named))
                .ok_or_else(|| bad("`service` must be the name of a service, such as `sshd`."))?;
            // As systemctl reads a name without its kind.
            service = Some(if host::init() == Init::Openrc {
                openrc::name_of(named)
                    .ok_or_else(|| bad("`service` must be the name of a service, such as `sshd`."))?
                    .to_string()
            } else if named.ends_with(".service") {
                named.to_string()
            } else {
                format!("{named}.service")
            });
        }
        let millis = |key: &str| match params.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(value) => value
                .as_u64()
                .map(Some)
                .ok_or_else(|| bad(&format!("`{key}` must be a whole number."))),
        };
        let heartbeat = millis("heartbeatMs")?
            .unwrap_or(HEARTBEAT)
            .clamp(*HEARTBEATS.start(), *HEARTBEATS.end());
        Ok(Asked {
            name,
            what: match name {
                RELEASE => What::Release,
                FELL_BACK => What::FellBack,
                SERVICE => What::Service(service),
                LOG_FLOOD => What::LogFlood,
                LOG_NEW_ERROR => What::LogNewError,
                _ => What::Disk,
            },
            cursor: match params.get("cursor") {
                None | Some(Value::Null) => None,
                Some(Value::String(cursor)) => Some(cursor.clone()),
                Some(_) => return Err(bad("`cursor` must be text or null.")),
            },
            max_age: millis("maxAgeMs")?.map(Duration::from_millis),
            heartbeat: Duration::from_millis(heartbeat),
            context: context.clone(),
        })
    }
}

// ------------------------------------------------------------------ one stream

/// Something that happened, as a source tells it.
struct Event {
    /// The same for the same happening, however often it is read.
    id: String,
    /// Unix seconds.
    at: u64,
    data: Value,
    /// Where to go on after it.
    cursor: Option<String>,
}

/// Where events come from. Letting go of it ends whatever it started.
trait Source {
    /// What becomes ready when there is news, for `poll`.
    fn wakes(&self) -> Option<RawFd>;
    /// When to look although nothing became ready.
    fn due(&self) -> Option<Instant>;
    /// What happened since the last look. `Err` is a fault that may pass.
    fn look(&mut self) -> Result<Vec<Event>, String>;
    /// Where a later stream goes on when nothing more happens.
    fn cursor(&mut self) -> Option<String>;
    /// What holds already, before the first look. A stream does not tell it;
    /// `recmcp events` does.
    fn holding(&mut self) -> Result<Vec<Event>, String>;
}

/// The source of what was asked for, and whether entries were lost since the
/// cursor.
fn source(asked: &Asked) -> Result<(Box<dyn Source>, bool), Wrong> {
    Ok(match &asked.what {
        What::Release => boxed(Releases::new(asked)?),
        What::FellBack => boxed(Fallen::new(asked)?),
        What::Service(service) if host::init() == Init::Openrc => {
            boxed((Openrc::new(service.clone())?, asked.cursor.is_some()))
        }
        What::Service(service) => boxed(Log::new(
            asked,
            Reading::Services(Services::new(&asked.context, service.clone())),
        )?),
        What::LogFlood => boxed(Log::new(asked, Reading::Flood(Flood::new()))?),
        What::LogNewError => boxed(Log::new(
            asked,
            Reading::NewError(NewError::new(&asked.context)),
        )?),
        What::Disk => boxed((Disks::new(), false)),
    })
}

/// Tell the host everything, until it takes the stream back or `send` says that
/// nobody hears it.
pub(crate) fn run(
    asked: &Asked,
    id: &Value,
    open: &Open,
    send: &dyn Fn(&Value) -> bool,
) -> Result<(), Wrong> {
    let (mut source, truncated) = source(asked)?;
    let say = |method: &str, mut params: Value| {
        if open.ended() {
            return false;
        }
        params["_meta"] = json!({ STREAM_KEY: id });
        send(&json!({
            "jsonrpc": "2.0",
            "method": format!("notifications/events/{method}"),
            "params": params,
        }))
    };
    let heartbeat = u64::try_from(asked.heartbeat.as_millis()).unwrap_or(HEARTBEAT);
    let mut going = say(
        "active",
        json!({ "cursor": source.cursor(), "truncated": truncated, "heartbeatMs": heartbeat }),
    );
    let mut said = Instant::now();
    let mut fault = false;
    while going {
        let beat = said + asked.heartbeat;
        let until = source.due().map_or(beat, |due| due.min(beat));
        let ready = sleep(open, source.wakes(), until);
        if open.ended() {
            break;
        }
        if ready || source.due().is_some_and(|due| due <= Instant::now()) {
            match source.look() {
                Ok(events) => {
                    fault = false;
                    for event in events {
                        going = say(
                            "event",
                            json!({
                                "eventId": event.id,
                                "name": asked.name,
                                "timestamp": utc(event.at),
                                "data": event.data,
                                "cursor": event.cursor,
                            }),
                        );
                        said = Instant::now();
                    }
                }
                // Once, until it works again.
                Err(_) if fault => {}
                Err(why) => {
                    fault = true;
                    going = say(
                        "error",
                        json!({ "error": { "code": INTERNAL, "message": why } }),
                    );
                    said = Instant::now();
                }
            }
        }
        if going && said + asked.heartbeat <= Instant::now() {
            going = say("heartbeat", json!({ "cursor": source.cursor() }));
            said = Instant::now();
        }
    }
    Ok(())
}

fn boxed(source: (impl Source + 'static, bool)) -> (Box<dyn Source>, bool) {
    (Box::new(source.0), source.1)
}

/// Sleep until the source has news, the stream ends or the time is there.
/// Whether the source has news.
fn sleep(open: &Open, source: Option<RawFd>, until: Instant) -> bool {
    let mut waits = [open.wake.as_raw_fd(), source.unwrap_or(-1)].map(|fd| libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    });
    // One more, so that the time is there when it wakes.
    let millis = until
        .saturating_duration_since(Instant::now())
        .as_millis()
        .saturating_add(1);
    let millis = i32::try_from(millis).unwrap_or(i32::MAX);
    let ready = unsafe { libc::poll(waits.as_mut_ptr(), 2, millis) };
    ready > 0 && waits[1].revents != 0
}

// ------------------------------------------------------------- `recmcp events`

/// One source that `recmcp events` follows.
struct Followed {
    name: &'static str,
    source: Box<dyn Source>,
    /// A fault was said, and it did not work again since.
    fault: bool,
}

/// `recmcp events`: every event of this computer, one JSON line each, first
/// what holds already (`held`) and then what happens, until standard input
/// closes.
pub fn print(surface: &Surface, dev: bool) -> anyhow::Result<()> {
    let context = Context::new(surface, dev, By::Agent);
    // The same events as `events/list` offers here, from the same sources.
    let offered = list(&context);
    let mut followed = Vec::new();
    for offer in offered["events"].as_array().into_iter().flatten() {
        let (name, what) = match offer["name"].as_str() {
            Some(RELEASE) => (RELEASE, What::Release),
            Some(FELL_BACK) => (FELL_BACK, What::FellBack),
            Some(SERVICE) => (SERVICE, What::Service(None)),
            Some(LOG_FLOOD) => (LOG_FLOOD, What::LogFlood),
            Some(LOG_NEW_ERROR) => (LOG_NEW_ERROR, What::LogNewError),
            _ => (DISK, What::Disk),
        };
        let asked = Asked {
            name,
            what,
            cursor: None,
            max_age: None,
            heartbeat: Duration::from_millis(HEARTBEAT),
            context: context.clone(),
        };
        // It fails here, before anything is printed, when the log is closed
        // to this account.
        let (source, _) = source(&asked).map_err(|wrong| anyhow::anyhow!("{}", wrong.text))?;
        followed.push(Followed {
            name,
            source,
            fault: false,
        });
    }
    if host::init() != Init::Openrc && !has_log(&context) {
        eprintln!("recmcp: there is neither systemd's log nor OpenRC here, so `{SERVICE}` and `{FELL_BACK}` are not watched.");
    }

    // What was told as held is not told again when the source reads it.
    let mut held = HashSet::new();
    for one in &mut followed {
        match one.source.holding() {
            Ok(events) => {
                for event in events {
                    if !line(one.name, &event, true) {
                        return Ok(());
                    }
                    held.insert(event.id);
                }
            }
            Err(why) => eprintln!("recmcp: {}: {why}", one.name),
        }
    }

    loop {
        // Standard input first, then what each source wakes by.
        let mut waits: Vec<libc::pollfd> = std::iter::once(0)
            .chain(followed.iter().map(|one| one.source.wakes().unwrap_or(-1)))
            .map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        let millis = followed
            .iter()
            .filter_map(|one| one.source.due())
            .min()
            .map_or(-1, |due| {
                let left = due.saturating_duration_since(Instant::now());
                i32::try_from(left.as_millis().saturating_add(1)).unwrap_or(i32::MAX)
            });
        let ready = unsafe { libc::poll(waits.as_mut_ptr(), waits.len() as libc::nfds_t, millis) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(anyhow::anyhow!("could not wait for events: {error}"));
        }
        if waits[0].revents != 0 {
            // Whatever is written there is thrown away; its end is ours.
            let mut piece = [0u8; 4096];
            match io::stdin().read(&mut piece) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return Ok(()),
            }
        }
        for (one, wait) in followed.iter_mut().zip(&waits[1..]) {
            if wait.revents == 0 && one.source.due().is_none_or(|due| due > Instant::now()) {
                continue;
            }
            match one.source.look() {
                Ok(events) => {
                    one.fault = false;
                    for event in events {
                        if !held.contains(&event.id) && !line(one.name, &event, false) {
                            return Ok(());
                        }
                    }
                }
                // Once, until it works again.
                Err(_) if one.fault => {}
                Err(why) => {
                    one.fault = true;
                    eprintln!("recmcp: {}: {why}", one.name);
                }
            }
        }
    }
}

/// One event on one line, at once. False when nobody reads any more.
fn line(name: &str, event: &Event, held: bool) -> bool {
    let mut said = json!({ "event": name, "at": event.at, "data": event.data });
    if held {
        said["held"] = json!(true);
    }
    let mut output = io::stdout().lock();
    writeln!(output, "{said}")
        .and_then(|()| output.flush())
        .is_ok()
}

// ------------------------------------------------------------------- the log

/// How long the log must have been followed in silence before the place to go on
/// from moves along with the clock, and how far behind the clock it stays. A
/// journalctl that just started can need many seconds for the old entries, and
/// is silent until then: what it did not say yet would be lost.
const MOVE_ON: Duration = Duration::from_secs(10 * 60);
const BEHIND: u64 = 60 * 1_000_000;
/// How long to wait before a journalctl that ended is started again.
const START_AGAIN: Duration = Duration::from_secs(5);
const START_AGAIN_MOST: Duration = Duration::from_secs(300);
/// The longest line of the log that is read. The fields that are asked for are
/// short; what is longer is not what this looks for.
const LONGEST_ENTRY: usize = 64 * 1024;

/// What the entries mean.
enum Reading {
    Services(Services),
    Recab,
    Flood(Flood),
    NewError(NewError),
}

/// The system log, followed by a `journalctl` that sleeps until there is
/// something new.
struct Log {
    program: PathBuf,
    reading: Reading,
    following: Option<Following>,
    /// Whether the entries already in the log at this cursor were read with a
    /// finite query before following live ones.
    history: bool,
    /// Every entry before this moment was read, in microseconds since 1970.
    /// That is the cursor.
    from: u64,
    again: Option<Instant>,
    patience: Duration,
}

struct Following {
    child: Child,
    output: ChildStdout,
    read: Vec<u8>,
    /// Inside a line that was too long.
    skipping: bool,
    /// When it was started, or said something last.
    said: Instant,
}

impl Drop for Following {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Log {
    fn new(asked: &Asked, reading: Reading) -> Result<(Log, bool), Wrong> {
        let program = journalctl(&asked.context);
        // Any entry of systemd's own: an account that may not read the system's
        // log gets none, and would wait in silence for what it never sees.
        let newest = first_entry(&program, "--lines=1");
        if !matches!(newest, Ok(Some(_))) {
            let account = user_info(euid()).map_or_else(|| "NAME".to_string(), |info| info.name);
            return Err(Wrong {
                code: FORBIDDEN,
                text: format!("This account may not read the system's log, where this event comes from. The person can allow it with `{}`; it holds from the next sign-in.", as_admin(&format!("usermod -aG systemd-journal {account}"))),
                data: Some(json!({ "reason": "the system's log is not readable" })),
            });
        }
        let now = micros_now();
        let mut from = now;
        let mut truncated = false;
        if let Some(cursor) = &asked.cursor {
            let place = cursor.parse::<u64>().ok().map(|place| place.min(now));
            let floor = asked
                .max_age
                .and_then(|age| u64::try_from(age.as_micros()).ok())
                .map_or(0, |age| now.saturating_sub(age));
            // What the log no longer holds cannot be told.
            let oldest = first_entry(&program, "--lines=+1").ok().flatten();
            let begins = floor.max(oldest.unwrap_or(0));
            truncated = place.is_none_or(|place| place < begins);
            from = place.map_or(now, |place| place.max(floor));
        }
        Ok((
            Log {
                program,
                reading,
                following: None,
                history: true,
                from,
                again: Some(Instant::now()),
                patience: START_AGAIN,
            },
            truncated,
        ))
    }

    fn since_arg(&self) -> String {
        format!(
            "--since=@{}.{:06}",
            self.from / 1_000_000,
            self.from % 1_000_000
        )
    }

    /// The fields that begin with `_` are the log's own and nobody else can
    /// write them: these entries are systemd's and recab's.
    fn filters(&self) -> Vec<String> {
        let mut words = Vec::new();
        match &self.reading {
            Reading::Services(services) => {
                words.push("_PID=1".to_string());
                for id in [UNIT_FAILED, UNIT_RESTARTS, UNIT_DONE] {
                    words.push(format!("MESSAGE_ID={id}"));
                }
                if let Some(only) = &services.only {
                    words.push(format!("UNIT={only}"));
                }
            }
            Reading::Recab => {
                words.push("_UID=0".to_string());
                words.push("_SYSTEMD_UNIT=recab-started.service".to_string());
            }
            Reading::Flood(_) | Reading::NewError(_) => {}
        }
        words
    }

    fn output_fields(&self) -> &'static str {
        match &self.reading {
            Reading::Services(_) | Reading::Recab => {
                "--output-fields=MESSAGE_ID,UNIT,UNIT_RESULT,MESSAGE"
            }
            Reading::Flood(_) => {
                "--output-fields=_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_COMM,_TRANSPORT,SYSLOG_IDENTIFIER"
            }
            Reading::NewError(_) => {
                "--output-fields=PRIORITY,MESSAGE_ID,_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_COMM,_TRANSPORT,SYSLOG_IDENTIFIER,MESSAGE"
            }
        }
    }

    fn extra_options(&self) -> Vec<&'static str> {
        match &self.reading {
            Reading::NewError(_) => vec!["--priority=3"],
            _ => Vec::new(),
        }
    }

    /// Read the entries a new stream starts from with a finite query. A
    /// journalctl --follow can start without replaying entries of an earlier
    /// boot when it follows the new boot's active journal, so this asks for
    /// them explicitly; the follow then continues after the last one.
    fn history(&self) -> Result<Vec<Entry>, String> {
        // Flood and NewError only follow live entries from now (NewError seeds
        // its known-kinds table separately with a bounded reverse scan).
        if matches!(&self.reading, Reading::Flood(_) | Reading::NewError(_)) {
            return Ok(Vec::new());
        }
        let mut command = Command::new(&self.program);
        command
            .args([
                "--quiet",
                "--no-pager",
                "--output=json",
                self.output_fields(),
            ])
            .args(self.extra_options())
            .arg(self.since_arg());
        for word in self.filters() {
            command.arg(word);
        }
        let output = command
            .current_dir("/")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map_err(|error| format!("The system's log could not be read: {error}"))?;
        if !output.status.success() {
            return Err("The system's log could not be read.".to_string());
        }
        Ok(output
            .stdout
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .filter_map(Entry::read)
            .collect())
    }

    fn follow(&self) -> io::Result<Following> {
        let mut command = Command::new(&self.program);
        command
            .args([
                "--quiet",
                "--no-pager",
                "--follow",
                "--no-tail",
                "--output=json",
                self.output_fields(),
            ])
            .args(self.extra_options())
            .arg(self.since_arg());
        for word in self.filters() {
            command.arg(word);
        }
        command
            .current_dir("/")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        // It ends with the thread that started it, also when this program is
        // killed and cannot end it.
        unsafe {
            command.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let output = child.stdout.take().expect("standard output is piped");
        unsafe { libc::fcntl(output.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) };
        Ok(Following {
            child,
            output,
            read: Vec::new(),
            skipping: false,
            said: Instant::now(),
        })
    }

    /// The entries that have come. False at the end when journalctl is gone.
    fn entries(&mut self) -> (Vec<Entry>, bool) {
        let mut entries = Vec::new();
        let Some(following) = &mut self.following else {
            return (entries, true);
        };
        let mut piece = [0u8; 16 * 1024];
        let alive = loop {
            match following.output.read(&mut piece) {
                Ok(0) => break false,
                Ok(read) => {
                    following.said = Instant::now();
                    following.read.extend_from_slice(&piece[..read]);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => break error.kind() == io::ErrorKind::WouldBlock,
            }
            while let Some(end) = following.read.iter().position(|byte| *byte == b'\n') {
                let line: Vec<u8> = following.read.drain(..=end).collect();
                if !std::mem::take(&mut following.skipping) {
                    entries.extend(Entry::read(&line));
                }
            }
            if following.read.len() > LONGEST_ENTRY {
                following.read.clear();
                following.skipping = true;
            }
        };
        (entries, alive)
    }

    fn heard(&mut self, entries: Vec<Entry>) -> Vec<Event> {
        let mut events = Vec::new();
        for entry in entries {
            self.from = self.from.max(entry.at + 1);
            match &mut self.reading {
                Reading::Services(services) => services.hear(entry),
                Reading::Recab => events.extend(
                    went_back(&entry).map(|data| fallen(&entry.boot, entry.at / 1_000_000, data)),
                ),
                Reading::Flood(flood) => events.extend(flood.hear(&entry)),
                Reading::NewError(ne) => events.extend(ne.hear(&entry)),
            }
        }
        match &mut self.reading {
            Reading::Services(services) => events.extend(services.settle(self.from)),
            Reading::Flood(flood) => events.extend(flood.flush(unix_secs())),
            Reading::Recab | Reading::NewError(_) => {}
        }
        events
    }
}

impl Source for Log {
    fn wakes(&self) -> Option<RawFd> {
        self.following
            .as_ref()
            .map(|following| following.output.as_raw_fd())
    }

    fn due(&self) -> Option<Instant> {
        let settled = match &self.reading {
            Reading::Services(services) => services.due(),
            Reading::Flood(flood) => flood.due(),
            Reading::Recab | Reading::NewError(_) => None,
        };
        [self.again, settled].into_iter().flatten().min()
    }

    fn look(&mut self) -> Result<Vec<Event>, String> {
        if self.history {
            match self.history() {
                Ok(entries) => {
                    self.history = false;
                    if !entries.is_empty() {
                        self.patience = START_AGAIN;
                    }
                    let events = self.heard(entries);
                    if !events.is_empty() {
                        return Ok(events);
                    }
                }
                Err(why) => {
                    self.again = Some(Instant::now() + self.patience);
                    self.patience = (self.patience * 2).min(START_AGAIN_MOST);
                    return Err(why);
                }
            }
        }
        let mut fault = false;
        if self.again.is_some_and(|again| again <= Instant::now()) {
            self.again = None;
            match self.follow() {
                Ok(following) => self.following = Some(following),
                Err(_) => fault = true,
            }
        }
        let (entries, alive) = self.entries();
        if !entries.is_empty() {
            self.patience = START_AGAIN;
        }
        if !alive {
            self.following = None;
            fault = true;
        }
        if fault {
            self.again = Some(Instant::now() + self.patience);
            self.patience = (self.patience * 2).min(START_AGAIN_MOST);
        }
        let events = self.heard(entries);
        if fault && events.is_empty() {
            return Err(
                "The system's log could not be followed. It is tried again, and what happens until then is told later."
                    .to_string(),
            );
        }
        Ok(events)
    }

    fn cursor(&mut self) -> Option<String> {
        let quiet = |following: &Following| following.said.elapsed() >= MOVE_ON;
        if self.following.as_ref().is_some_and(quiet) {
            self.from = self.from.max(micros_now().saturating_sub(BEHIND));
        }
        Some(match &self.reading {
            Reading::Services(services) => services.place(self.from),
            Reading::Recab | Reading::Flood(_) | Reading::NewError(_) => self.from.to_string(),
        })
    }

    fn holding(&mut self) -> Result<Vec<Event>, String> {
        match &mut self.reading {
            Reading::Services(services) => services.failed(self.from),
            // `Fallen` asks for it; `Flood` and `NewError` alert only on new activity.
            Reading::Recab | Reading::Flood(_) | Reading::NewError(_) => Ok(Vec::new()),
        }
    }
}

/// The time of the first entry journalctl gives of systemd's own, if any.
fn first_entry(program: &Path, which: &str) -> Result<Option<u64>, Failure> {
    let said = ask(&[
        &program.display().to_string(),
        "--quiet",
        "--no-pager",
        "--output=json",
        "--output-fields=MESSAGE_ID",
        which,
        "_PID=1",
    ])?;
    Ok(said
        .lines()
        .find_map(|line| Entry::read(line.as_bytes()))
        .map(|entry| entry.at))
}

/// What a program says on standard output, under the rules and the time limit
/// of every read here.
fn ask(argv: &[&str]) -> Result<String, Failure> {
    #[derive(Debug)]
    struct One(Vec<String>);
    impl ops::Own for One {
        fn compose(&self, ctx: &Ctx) -> Result<Value, Failure> {
            Ok(Value::String(ctx.run_words(&self.0)?.stdout))
        }
    }
    let argv = argv.iter().map(|word| (*word).to_string()).collect();
    match Read::own(One(argv)).read()? {
        Value::String(said) => Ok(said),
        _ => Ok(String::new()),
    }
}

fn micros_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_micros()).ok())
        .unwrap_or(0)
}

/// One entry of the log, as far as anything here needs it.
struct Entry {
    /// Microseconds since 1970, and since the computer started.
    at: u64,
    since_start: u64,
    boot: String,
    /// From its place in the log: the same entry has the same one always.
    id: String,
    message_id: String,
    unit: String,
    result: String,
    /// Only recab's is looked at, and only for the words it is known to say;
    /// for `log_new_error`, only hashed into the kind id and never emitted.
    message: String,
    priority: u8,
    sender: String,
}

impl Entry {
    fn read(line: &[u8]) -> Option<Entry> {
        let fields: Value = serde_json::from_slice(line).ok()?;
        let map = fields.as_object()?;
        let text = |key: &str| fields[key].as_str().unwrap_or_default().to_string();
        let cursor = text("__CURSOR");
        // The log's own number and the entry's in it.
        let place: Vec<&str> = cursor
            .split(';')
            .filter(|part| part.starts_with("s=") || part.starts_with("i="))
            .collect();
        let (sender, _) = journal::sender_of(map);
        let priority = text("PRIORITY").parse::<u8>().unwrap_or(6).min(7);
        Some(Entry {
            at: text("__REALTIME_TIMESTAMP").parse().ok()?,
            since_start: text("__MONOTONIC_TIMESTAMP").parse().unwrap_or(0),
            boot: text("_BOOT_ID"),
            id: short_hash(&place.join(";")),
            message_id: text("MESSAGE_ID"),
            unit: text("UNIT"),
            result: text("UNIT_RESULT"),
            message: journal::decode_field(map.get("MESSAGE")),
            priority,
            sender,
        })
    }
}

// ------------------------------------------------------ log_flood & log_new_error

/// Threshold for `log_flood`: > 1,000 lines/minute for 3 consecutive minutes.
const FLOOD_THRESHOLD: u64 = 1_000;
const FLOOD_STREAK: u32 = 3;
/// Quiet minutes required before alerting again for the same sender.
const FLOOD_QUIET_RESET: u32 = 10;
const MAX_FLOOD_SENDERS: usize = 500;
const MAX_KNOWN_KINDS: usize = 10_000;
const SEED_TIMEOUT: Duration = Duration::from_secs(5);

struct SenderWindow {
    current_minute: u64,
    current_count: u64,
    /// Consecutive completed minutes over `FLOOD_THRESHOLD`.
    streak: u32,
    /// Sum of counts during the current streak.
    streak_sum: u64,
    /// Consecutive completed minutes below `FLOOD_THRESHOLD`.
    quiet: u32,
    alerted: bool,
}

struct Flood {
    senders: HashMap<String, SenderWindow>,
    next_flush: Instant,
    last_minute: u64,
}

impl Flood {
    fn new() -> Self {
        Self {
            senders: HashMap::new(),
            next_flush: Instant::now() + Duration::from_secs(60),
            last_minute: unix_secs() / 60,
        }
    }

    fn due(&self) -> Option<Instant> {
        Some(self.next_flush)
    }

    fn hear(&mut self, entry: &Entry) -> Vec<Event> {
        let minute = entry.at / 1_000_000 / 60;
        let mut events = self.advance_to(minute, entry.at / 1_000_000);
        if let Some(w) = self.senders.get_mut(&entry.sender) {
            if w.current_minute == minute {
                w.current_count += 1;
            } else {
                w.current_minute = minute;
                w.current_count = 1;
            }
            return events;
        }
        if self.senders.len() >= MAX_FLOOD_SENDERS {
            // Evict the sender with the lowest current count so flooders stay tracked.
            if let Some(evict) = self
                .senders
                .iter()
                .min_by_key(|(_, w)| (u64::from(w.alerted), w.streak, w.current_count))
                .map(|(k, _)| k.clone())
            {
                self.senders.remove(&evict);
            }
        }
        self.senders.insert(
            entry.sender.clone(),
            SenderWindow {
                current_minute: minute,
                current_count: 1,
                streak: 0,
                streak_sum: 0,
                quiet: 0,
                alerted: false,
            },
        );
        // Check if we crossed a minute boundary while streaming.
        events.extend(self.flush(unix_secs()));
        events
    }

    fn flush(&mut self, now_secs: u64) -> Vec<Event> {
        let now_minute = now_secs / 60;
        self.next_flush = Instant::now() + Duration::from_secs(60 - (now_secs % 60) + 1);
        if now_minute <= self.last_minute {
            return Vec::new();
        }
        self.advance_to(now_minute, now_secs)
    }

    fn advance_to(&mut self, target_minute: u64, now_secs: u64) -> Vec<Event> {
        if target_minute <= self.last_minute {
            return Vec::new();
        }
        let mut events = Vec::new();
        let mut to_remove = Vec::new();
        for (sender, w) in &mut self.senders {
            while w.current_minute < target_minute {
                let count = w.current_count;
                w.current_count = 0;
                w.current_minute += 1;
                if count > FLOOD_THRESHOLD {
                    w.streak += 1;
                    w.streak_sum = w.streak_sum.saturating_add(count);
                    w.quiet = 0;
                    if w.streak >= FLOOD_STREAK && !w.alerted {
                        w.alerted = true;
                        let avg = w.streak_sum / u64::from(w.streak.max(1));
                        events.push(Event {
                            id: short_hash(&format!("{LOG_FLOOD} {sender} {target_minute}")),
                            at: now_secs,
                            data: json!({
                                "sender": sender,
                                "lines_per_minute": avg,
                                "found_at": utc(now_secs),
                            }),
                            cursor: Some((now_secs * 1_000_000).to_string()),
                        });
                    }
                } else {
                    w.streak = 0;
                    w.streak_sum = 0;
                    w.quiet = w.quiet.saturating_add(1);
                    if w.quiet >= FLOOD_QUIET_RESET {
                        w.alerted = false;
                        to_remove.push(sender.clone());
                        break;
                    }
                }
            }
        }
        for key in to_remove {
            self.senders.remove(&key);
        }
        self.last_minute = target_minute;
        events
    }
}

struct NewError {
    boot: String,
    known: HashSet<String>,
    told_this_boot: HashSet<String>,
}

impl NewError {
    fn new(context: &Context) -> Self {
        let mut ne = Self {
            boot: this_boot(),
            known: HashSet::new(),
            told_this_boot: HashSet::new(),
        };
        ne.seed(&journalctl(context));
        ne
    }

    /// Seed known kinds from existing p0..p3 entries (bounded to 5s and 10,000 IDs).
    fn seed(&mut self, program: &Path) {
        let deadline = Instant::now() + SEED_TIMEOUT;
        let Ok(mut child) = Command::new(program)
            .args([
                "--quiet",
                "--no-pager",
                "--reverse",
                "--priority=3",
                "--output=json",
                "--output-fields=PRIORITY,MESSAGE_ID,_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_COMM,_TRANSPORT,SYSLOG_IDENTIFIER,MESSAGE",
            ])
            .current_dir("/")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
        else {
            return;
        };
        let pgid = child.id() as i32;
        if let Some(stdout) = child.stdout.take() {
            use std::io::BufRead;
            let mut reader = io::BufReader::new(stdout);
            let mut line = Vec::with_capacity(2048);
            loop {
                if Instant::now() >= deadline || self.known.len() >= MAX_KNOWN_KINDS {
                    break;
                }
                line.clear();
                match reader.read_until(b'\n', &mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if let Some(entry) = Entry::read(&line) {
                            let kid = journal::kind_id(
                                &entry.sender,
                                entry.priority,
                                &entry.message_id,
                                &entry.message,
                            );
                            self.known.insert(kid);
                        }
                    }
                }
            }
        }
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
        let _ = child.kill();
        let _ = child.wait();
    }

    fn hear(&mut self, entry: &Entry) -> Option<Event> {
        if entry.priority > 3 {
            return None;
        }
        if !entry.boot.is_empty() && entry.boot != self.boot {
            self.boot = entry.boot.clone();
            self.told_this_boot.clear();
        }
        let kid = journal::kind_id(
            &entry.sender,
            entry.priority,
            &entry.message_id,
            &entry.message,
        );
        if self.known.contains(&kid) || self.told_this_boot.contains(&kid) {
            return None;
        }
        if self.known.len() < MAX_KNOWN_KINDS {
            self.known.insert(kid.clone());
        }
        self.told_this_boot.insert(kid.clone());
        let at = entry.at / 1_000_000;
        Some(Event {
            id: short_hash(&format!("{LOG_NEW_ERROR} {} {kid}", self.boot)),
            at,
            data: json!({
                "sender": entry.sender,
                "importance": entry.priority,
                "id": kid,
                "found_at": utc(at),
            }),
            cursor: Some((entry.at + 1).to_string()),
        })
    }
}

fn short_hash(text: &str) -> String {
    Sha256::digest(text.as_bytes())[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

// ---------------------------------------------------------------- the services

/// What systemd marks its entries with (`systemd/sd-messages.h`): a unit ended
/// in failure, one will be started again, and one ended well.
const UNIT_FAILED: &str = "d9b373ed55a64feb8242e02dbe79a49c";
const UNIT_RESTARTS: &str = "5eb03494b6584870a536b337290809b3";
const UNIT_DONE: &str = "7ad2d189f7e94e70a38c781354912448";

/// How long a failure waits for systemd to start the service again, which is
/// then no failure that stays.
const SETTLES: Duration = Duration::from_secs(1);
/// How long a service must have run, in microseconds, before its next failure is
/// another one and not the same.
const WORKED: u64 = 60 * 1_000_000;
/// How many services are remembered.
const MOST_SERVICES: usize = 500;

struct Services {
    systemctl: PathBuf,
    only: Option<String>,
    /// Failures that were not told yet, the last of each service.
    waiting: BTreeMap<String, Waiting>,
    /// When a service that was told failed: the start of the computer, and the
    /// time from there. It is forgotten when the service ends well.
    told: HashMap<String, (String, u64)>,
}

struct Waiting {
    entry: Entry,
    due: Instant,
    looked: bool,
}

impl Services {
    fn new(context: &Context, only: Option<String>) -> Services {
        Services {
            systemctl: systemctl(context),
            only,
            waiting: BTreeMap::new(),
            told: HashMap::new(),
        }
    }

    fn due(&self) -> Option<Instant> {
        self.waiting.values().map(|waiting| waiting.due).min()
    }

    fn hear(&mut self, entry: Entry) {
        if !unit_name(&entry.unit) || !entry.unit.ends_with(".service") {
            return;
        }
        match entry.message_id.as_str() {
            UNIT_RESTARTS => {
                self.waiting.remove(&entry.unit);
            }
            UNIT_DONE => {
                self.told.remove(&entry.unit);
            }
            UNIT_FAILED => {
                self.waiting.insert(
                    entry.unit.clone(),
                    Waiting {
                        entry,
                        due: Instant::now() + SETTLES,
                        looked: false,
                    },
                );
            }
            _ => {}
        }
    }

    /// The failures that stayed, oldest first.
    fn settle(&mut self, from: u64) -> Vec<Event> {
        let now = Instant::now();
        let mut due: Vec<(u64, String)> = self
            .waiting
            .iter()
            .filter(|(_, waiting)| waiting.due <= now)
            .map(|(unit, waiting)| (waiting.entry.at, unit.clone()))
            .collect();
        due.sort();
        let mut events = Vec::new();
        for (_, unit) in due {
            let state = self.state(&unit);
            let Some(mut waiting) = self.waiting.remove(&unit) else {
                continue;
            };
            let (active, sub) = state.as_ref().map_or(("", ""), |state| {
                (state.active.as_str(), state.sub.as_str())
            });
            if sub.starts_with("auto-restart") {
                continue;
            }
            // It may run again because systemd started it just now, and the
            // entry that says so is on its way. Or it failed some time ago and
            // was repaired since, and then it still is news.
            if active != "failed" && !waiting.looked {
                waiting.looked = true;
                waiting.due = now + SETTLES;
                self.waiting.insert(unit, waiting);
                continue;
            }
            let entry = waiting.entry;
            // systemd calls a service active from its start, so one that is
            // started again and again by hand or by an agent would be news
            // each time. It must have run for a while in between.
            let worked_since = |start: u64| {
                state.as_ref().is_none_or(|state| {
                    state.worked_from > start
                        && entry.since_start.saturating_sub(state.worked_from) >= WORKED
                })
            };
            let holds = self
                .told
                .get(&unit)
                .is_some_and(|(boot, start)| *boot == entry.boot && !worked_since(*start));
            if holds {
                continue;
            }
            events.push(self.tell(unit, entry, from));
        }
        events
    }

    /// The event of one failure, which is remembered as told.
    fn tell(&mut self, unit: String, entry: Entry, from: u64) -> Event {
        if self.told.len() >= MOST_SERVICES {
            self.told.clear();
        }
        let at = entry.at / 1_000_000;
        let data = json!({
            "service": unit,
            "result": plain_result(&entry.result),
            "failed_at": utc(at),
        });
        self.told.insert(unit, (entry.boot, entry.since_start));
        Event {
            id: entry.id,
            at,
            data,
            cursor: Some(self.place(from)),
        }
    }

    /// The services that are failed now, as `system` lists them, as systemd
    /// says when and how each ended.
    fn failed(&mut self, from: u64) -> Result<Vec<Event>, String> {
        let program = self.systemctl.display().to_string();
        let mut words = vec![program.as_str()];
        words.extend(FAILED_SERVICES);
        let said = ask(&words).map_err(|_| "The failed services could not be listed.")?;
        let mut events = Vec::new();
        for unit in failed_units(&said) {
            if !unit_name(&unit)
                || !unit.ends_with(".service")
                || self.only.as_ref().is_some_and(|only| *only != unit)
            {
                continue;
            }
            let Ok(said) = ask(&[
                &program,
                "show",
                "--no-pager",
                "--timestamp=unix",
                "--property=Result,StateChangeTimestamp,StateChangeTimestampMonotonic",
                "--",
                &unit,
            ]) else {
                continue;
            };
            let value = |key: &str| value_of(&said, key);
            // `@SECONDS`.
            let at = value("StateChangeTimestamp")
                .trim_start_matches('@')
                .parse::<u64>()
                .unwrap_or(0)
                .saturating_mul(1_000_000);
            let entry = Entry {
                at,
                since_start: value("StateChangeTimestampMonotonic").parse().unwrap_or(0),
                boot: this_boot(),
                id: short_hash(&format!("{SERVICE} {unit} {at}")),
                message_id: UNIT_FAILED.to_string(),
                unit: unit.clone(),
                result: value("Result"),
                message: String::new(),
                priority: 3,
                sender: unit.clone(),
            };
            events.push(self.tell(unit, entry, from));
        }
        events.sort_by_key(|event| event.at);
        Ok(events)
    }

    /// Where to go on: at the oldest failure that still waits.
    fn place(&self, from: u64) -> String {
        self.waiting
            .values()
            .map(|waiting| waiting.entry.at)
            .min()
            .map_or(from, |oldest| oldest.min(from))
            .to_string()
    }

    fn state(&self, unit: &str) -> Option<UnitState> {
        let said = ask(&[
            &self.systemctl.display().to_string(),
            "show",
            "--no-pager",
            "--property=ActiveState,SubState,ActiveEnterTimestampMonotonic",
            "--",
            unit,
        ])
        .ok()?;
        let value = |key: &str| value_of(&said, key);
        Some(UnitState {
            active: value("ActiveState"),
            sub: value("SubState"),
            worked_from: value("ActiveEnterTimestampMonotonic").parse().unwrap_or(0),
        })
    }
}

/// One property of what `systemctl show` says.
fn value_of(said: &str, key: &str) -> String {
    said.lines()
        .find_map(|line| line.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_default()
        .to_string()
}

/// The start of the computer, as the log names it.
fn this_boot() -> String {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .unwrap_or_default()
        .trim()
        .replace('-', "")
}

struct UnitState {
    active: String,
    sub: String,
    /// When it last ran well, in microseconds since the computer started.
    worked_from: u64,
}

/// systemd's word for how a service ended, or none of it.
fn plain_result(result: &str) -> &str {
    let plain = !result.is_empty()
        && result.len() <= 40
        && result
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'-');
    if plain {
        result
    } else {
        "unknown"
    }
}

// ------------------------------------------------------------------ the roots

/// What recab says when a root did not start well (`recab started`, once for
/// each start): which root, and which one it goes back to.
fn went_back(entry: &Entry) -> Option<Value> {
    let said = entry.message.strip_prefix("recab: root ")?;
    let letter = |text: &str| ["A", "B"].into_iter().find(|root| text.starts_with(root));
    let root = letter(said)?;
    let (how, before) = if said[1..].starts_with(" finished starting, but ") {
        ("next_start", "which goes back to root ")
    } else {
        ("restarted", "so the machine restarts into the default (")
    };
    let target = said.rsplit_once(before)?.1;
    let mut data = json!({
        "root": root,
        "how": how,
        "found_at": utc(entry.at / 1_000_000),
    });
    if let Some(back_to) = letter(target.strip_prefix("root ").unwrap_or(target)) {
        data["back_to"] = json!(back_to);
    }
    Some(data)
}

/// What became of a root since it was last written.
pub(crate) enum Tried {
    /// It was started, did not start well, and recab went back: the same facts
    /// as in `root_fell_back`.
    WentBack(Value),
    /// It was started, and recab said nothing of going back.
    Started,
    /// The log reaches back that far and knows no start of it.
    No,
    /// The log does not say: it is not there, does not reach back that far, or
    /// this account may not read it.
    Unknown,
}

/// The newest recab fallback, with the same facts as `root_fell_back`: from
/// recab's file while it still holds, or without one from the system log.
/// `system` uses it when the account cannot read the private ESP's
/// `loader.conf` through `recab status`.
pub(crate) fn fell_back(context: &Context) -> Option<Value> {
    if let Some(recorded) = Recorded::read() {
        return recorded.holds(context).then_some(recorded.data);
    }
    let program = journalctl(context);
    if !program.exists() {
        return None;
    }
    newest_fallback(&program).map(|(_, facts)| facts)
}

fn newest_fallback(program: &Path) -> Option<(Entry, Value)> {
    let words = [
        program.display().to_string(),
        "--quiet".to_string(),
        "--no-pager".to_string(),
        "--output=json".to_string(),
        "--output-fields=MESSAGE".to_string(),
        "--lines=200".to_string(),
        "_UID=0".to_string(),
        "_SYSTEMD_UNIT=recab-started.service".to_string(),
    ];
    let argv: Vec<&str> = words.iter().map(String::as_str).collect();
    let said = ask(&argv).ok()?;
    said.lines()
        .filter_map(|line| Entry::read(line.as_bytes()))
        .rev()
        .find_map(|entry| went_back(&entry).map(|facts| (entry, facts)))
}

/// The fallback that still holds: one found since this start of the computer,
/// or in the start before it, which is the one that restarted into this root.
fn still_back(program: &Path) -> Option<Event> {
    let (entry, data) = newest_fallback(program)?;
    if entry.boot != this_boot() && boot_before(program).as_ref() != Some(&entry.boot) {
        return None;
    }
    Some(fallen(&entry.boot, entry.at / 1_000_000, data))
}

/// The start of the computer before this one, as the journal names it.
fn boot_before(program: &Path) -> Option<String> {
    let said = ask(&[
        &program.display().to_string(),
        "--quiet",
        "--no-pager",
        "--output=json",
        "--output-fields=MESSAGE_ID",
        "--boot=-1",
        "--lines=1",
        "_PID=1",
    ])
    .ok()?;
    said.lines()
        .find_map(|line| Entry::read(line.as_bytes()))
        .map(|entry| entry.boot)
}

/// Where recab says that a root did not start well: the last one that did not.
/// Without one nothing of the kind happened, or an older recab said it in the
/// log only.
const FALLEN: &str = "/var/lib/recab/fell-back.json";
/// How long after a fallback the computer has to have started for it to be news
/// yet, where no journal says which start came before this one.
const A_DAY: u64 = 24 * 60 * 60;
/// recab says it in the log and writes its file in the same moment, and a start
/// of the computer has only one such moment. So the place to go on from after
/// it is so many seconds later, behind both.
const BOTH_SAID: u64 = 30;

/// What that file says.
struct Recorded {
    boot: String,
    at: u64,
    data: Value,
}

impl Recorded {
    fn read() -> Option<Recorded> {
        let text = ops::read_regular(Path::new(FALLEN)).ok()?;
        let said: Value = serde_json::from_slice(&text).ok()?;
        let one_of = |key: &str, known: [&'static str; 2]| {
            let word = said[key].as_str()?;
            known.into_iter().find(|each| *each == word)
        };
        if said["schema_version"] != 1 {
            return None;
        }
        let at = said["found_at"].as_str().and_then(tools::rfc3339)?;
        let mut data = json!({
            "root": one_of("root", ["A", "B"])?,
            "how": one_of("how", ["next_start", "restarted"])?,
            "found_at": utc(at),
        });
        if let Some(back_to) = one_of("back_to", ["A", "B"]) {
            data["back_to"] = json!(back_to);
        }
        Some(Recorded {
            boot: said["boot_id"].as_str()?.replace('-', ""),
            at,
            data,
        })
    }

    /// Whether it was found since this start of the computer or in the start
    /// before it. OpenRC keeps no list of the starts: there this start has to
    /// have come within [`A_DAY`].
    fn holds(&self, context: &Context) -> bool {
        if self.boot == this_boot() {
            return true;
        }
        let journal = journalctl(context);
        if journal.exists() {
            if let Some(before) = boot_before(&journal) {
                return before == self.boot;
            }
        }
        started_at().is_some_and(|at| at.saturating_sub(self.at) < A_DAY)
    }

    fn event(self) -> Event {
        fallen(&self.boot, self.at, self.data)
    }
}

/// The event of one fallback, the same whichever source tells it.
fn fallen(boot: &str, at: u64, data: Value) -> Event {
    Event {
        id: short_hash(&format!("{FELL_BACK} {boot}")),
        at,
        data,
        cursor: Some(((at + BOTH_SAID) * 1_000_000).to_string()),
    }
}

/// The source of `root_fell_back`: recab's file, watched by the kernel, and
/// where systemd keeps a log also that, for a recab that writes no file. What
/// both say is told once.
struct Fallen {
    context: Context,
    watch: OwnedFd,
    /// Ready when the file or the log has news.
    either: OwnedFd,
    log: Option<Log>,
    /// What was found before this moment is not told, in microseconds.
    from: u64,
    told: HashSet<String>,
    due: Option<Instant>,
}

impl Fallen {
    fn new(asked: &Asked) -> Result<(Fallen, bool), Wrong> {
        let now = micros_now();
        let (log, from, truncated) = if has_log(&asked.context) {
            let (log, truncated) = Log::new(asked, Reading::Recab)?;
            let from = log.from;
            (Some(log), from, truncated)
        } else {
            let place = asked
                .cursor
                .as_ref()
                .map(|cursor| cursor.parse::<u64>().ok());
            let floor = asked
                .max_age
                .and_then(|age| u64::try_from(age.as_micros()).ok())
                .map_or(0, |age| now.saturating_sub(age));
            let from = place
                .flatten()
                .map_or(now, |place| place.min(now).max(floor));
            (None, from, matches!(place, Some(None)))
        };
        let watch = notices()?;
        let either = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if either < 0 {
            return Err(Wrong::new(INTERNAL, "The stream could not start."));
        }
        let fallen = Fallen {
            context: asked.context.clone(),
            watch,
            either: unsafe { OwnedFd::from_raw_fd(either) },
            log,
            from,
            told: HashSet::new(),
            due: Some(Instant::now()),
        };
        fallen.wake_by(fallen.watch.as_raw_fd());
        Ok((fallen, truncated))
    }

    /// The kernel forgets one that was closed by itself, and one that is there
    /// already stays.
    fn wake_by(&self, fd: RawFd) {
        let mut wants = libc::epoll_event {
            events: libc::EPOLLIN as u32,
            u64: 0,
        };
        unsafe { libc::epoll_ctl(self.either.as_raw_fd(), libc::EPOLL_CTL_ADD, fd, &mut wants) };
    }
}

impl Source for Fallen {
    fn wakes(&self) -> Option<RawFd> {
        Some(self.either.as_raw_fd())
    }

    fn due(&self) -> Option<Instant> {
        let log = self.log.as_ref().and_then(Source::due);
        [self.due, log].into_iter().flatten().min()
    }

    fn look(&mut self) -> Result<Vec<Event>, String> {
        self.due = None;
        noticed(&self.watch);
        if let Some(folder) = Path::new(FALLEN).parent() {
            watch_folder(&self.watch, folder);
        }
        let from = self.from;
        let mut found: Vec<Event> = Recorded::read()
            .filter(|recorded| (recorded.at + 1) * 1_000_000 > from)
            .map(Recorded::event)
            .into_iter()
            .collect();
        let mut fault = None;
        if let Some(log) = &mut self.log {
            match log.look() {
                Ok(events) => found.extend(events),
                Err(why) => fault = Some(why),
            }
            if let Some(fd) = self.log.as_ref().and_then(Source::wakes) {
                self.wake_by(fd);
            }
        }
        found.retain(|event| self.told.insert(event.id.clone()));
        found.sort_by_key(|event| event.at);
        if let Some(last) = found.last() {
            self.from = self.from.max((last.at + BOTH_SAID) * 1_000_000);
        }
        match fault {
            Some(why) if found.is_empty() => Err(why),
            _ => Ok(found),
        }
    }

    fn cursor(&mut self) -> Option<String> {
        let log = self
            .log
            .as_mut()
            .and_then(Source::cursor)
            .and_then(|cursor| cursor.parse().ok());
        Some(self.from.max(log.unwrap_or(0)).to_string())
    }

    fn holding(&mut self) -> Result<Vec<Event>, String> {
        let held = match (Recorded::read(), &self.log) {
            (Some(recorded), _) => recorded.holds(&self.context).then(|| recorded.event()),
            (None, Some(log)) => still_back(&log.program),
            (None, None) => None,
        };
        self.told.extend(held.iter().map(|event| event.id.clone()));
        Ok(held.into_iter().collect())
    }
}

/// What the log says of `root` since the second `since`, or of the whole
/// log when no record names a time. recab's own state forgets it at the next
/// start (and a fresh installation has no `other.json` yet). Its file of the
/// last fallback comes first; whether a root was started otherwise only the
/// journal knows, and on OpenRC nothing does.
pub(crate) fn tried(context: &Context, root: &str, since: Option<u64>) -> Tried {
    if let Some(recorded) = Recorded::read() {
        if recorded.data["root"] == root && since.is_none_or(|since| recorded.at >= since) {
            return Tried::WentBack(recorded.data);
        }
    }
    let program = journalctl(context);
    if !program.exists() {
        return Tried::Unknown;
    }
    let mut words = vec![
        program.display().to_string(),
        "--quiet".to_string(),
        "--no-pager".to_string(),
        "--output=json".to_string(),
        "--output-fields=MESSAGE".to_string(),
        "--lines=200".to_string(),
    ];
    if let Some(since) = since {
        words.push(format!("--since=@{since}"));
    }
    words.push("_UID=0".to_string());
    words.push("_SYSTEMD_UNIT=recab-started.service".to_string());
    let argv: Vec<&str> = words.iter().map(String::as_str).collect();
    let said = ask(&argv).unwrap_or_default();
    // With a space behind the letter it speaks of its own start, and with a
    // colon of what it found in the other root.
    let starts: Vec<Entry> = said
        .lines()
        .filter_map(|line| Entry::read(line.as_bytes()))
        .filter(|entry| entry.message.starts_with(&format!("recab: root {root} ")))
        .collect();
    if let Some(facts) = starts.iter().rev().find_map(went_back) {
        return Tried::WentBack(facts);
    }
    if !starts.is_empty() {
        return Tried::Started;
    }
    let Some(since) = since else {
        return Tried::Unknown;
    };
    match first_entry(&program, "--lines=+1") {
        Ok(Some(oldest)) if oldest / 1_000_000 <= since => Tried::No,
        _ => Tried::Unknown,
    }
}

// ------------------------------------------------------ files that are watched

/// What the kernel tells of folders.
fn notices() -> Result<OwnedFd, Wrong> {
    match unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) } {
        -1 => Err(Wrong::new(INTERNAL, "The stream could not start.")),
        watch => Ok(unsafe { OwnedFd::from_raw_fd(watch) }),
    }
}

/// Have it tell what is made in this folder, and what `more` asks for. The
/// number of the watch, which stays the same for the same folder.
fn watch_one(watch: &OwnedFd, folder: &Path, more: u32) -> Option<i32> {
    const NEWS: u32 = libc::IN_CLOSE_WRITE
        | libc::IN_MOVED_TO
        | libc::IN_CREATE
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF;
    let path = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    let number = unsafe { libc::inotify_add_watch(watch.as_raw_fd(), path.as_ptr(), NEWS | more) };
    (number >= 0).then_some(number)
}

/// Watch the folder, or the nearest one above it until it is made.
fn watch_folder(watch: &OwnedFd, folder: &Path) {
    let _ = folder
        .ancestors()
        .find_map(|folder| watch_one(watch, folder, 0));
}

/// What it told since the last time: in which watch, and the name.
fn noticed(watch: &OwnedFd) -> Vec<(i32, String)> {
    const HEAD: usize = std::mem::size_of::<libc::inotify_event>();
    let mut told = Vec::new();
    let mut piece = [0u8; 4096];
    loop {
        let read = unsafe { libc::read(watch.as_raw_fd(), piece.as_mut_ptr().cast(), piece.len()) };
        let Some(mut rest) = usize::try_from(read)
            .ok()
            .filter(|read| *read > 0)
            .map(|read| &piece[..read])
        else {
            return told;
        };
        // The watch, what happened, a cookie, the length of the name, the name.
        while rest.len() >= HEAD {
            let number = |at: usize| {
                i32::from_ne_bytes([rest[at], rest[at + 1], rest[at + 2], rest[at + 3]])
            };
            let length = usize::try_from(number(12))
                .unwrap_or(0)
                .min(rest.len() - HEAD);
            let name = rest[HEAD..HEAD + length].split(|byte| *byte == 0).next();
            told.push((
                number(0),
                String::from_utf8_lossy(name.unwrap_or_default()).into_owned(),
            ));
            rest = &rest[HEAD + length..];
        }
    }
}

// ------------------------------------------------------ the services of OpenRC

/// How often `rc-status` looks whose program is gone, and how soon again after it
/// found one: a service that restarts just then has none for a moment.
const CRASHES_EVERY: Duration = Duration::from_secs(60);
const SURE_AFTER: Duration = Duration::from_secs(3);
/// How long after a service left `starting` OpenRC has noted that it waits for
/// another one.
const NOTED_AFTER: Duration = Duration::from_millis(200);

/// The source of `service_failed` where OpenRC runs the system. It marks a
/// service that did not start in `failed`, and empties that folder once the
/// computer has started, so what the kernel told of it counts and not only what
/// is there. Of a start after that it marks no failure: the service leaves
/// `starting`, is not up and does not wait for another one.
struct Openrc {
    only: Option<String>,
    watch: OwnedFd,
    /// The numbers of the watches of `failed`, `started` and `starting`. A folder
    /// that is made anew gets another one.
    failed: HashSet<i32>,
    started: HashSet<i32>,
    starting: HashSet<i32>,
    /// The failures that were told, or held already when this began. One is
    /// forgotten when its service is up again.
    told: HashSet<String>,
    held: Vec<Event>,
    /// What `rc-status` named the last time and was not told.
    unsure: BTreeSet<String>,
    due: Instant,
}

impl Openrc {
    fn new(only: Option<String>) -> Result<Openrc, Wrong> {
        let mut services = Openrc {
            only,
            watch: notices()?,
            failed: HashSet::new(),
            started: HashSet::new(),
            starting: HashSet::new(),
            told: HashSet::new(),
            held: Vec::new(),
            unsure: BTreeSet::new(),
            due: Instant::now() + CRASHES_EVERY,
        };
        // First the watch, then the look: nothing is missed between them.
        services.folders();
        let failed = failed_on_openrc(crashed_now().unwrap_or_default());
        services.held = failed
            .into_iter()
            .filter_map(|(name, how)| services.tell(name, how))
            .collect();
        Ok(services)
    }

    /// Watch the folders of the services that failed, that are up and that
    /// start, and the one above them for when those are made.
    fn folders(&mut self) {
        let state = Path::new(openrc::STATE);
        watch_folder(&self.watch, state);
        self.failed
            .extend(watch_one(&self.watch, &state.join("failed"), 0));
        self.started
            .extend(watch_one(&self.watch, &state.join("started"), 0));
        self.starting.extend(watch_one(
            &self.watch,
            &state.join("starting"),
            libc::IN_DELETE,
        ));
    }

    /// The event of a failure that was not told yet.
    fn tell(&mut self, name: String, how: &str) -> Option<Event> {
        if openrc::name_of(&name) != Some(&name)
            || self.only.as_ref().is_some_and(|only| *only != name)
            || !self.told.insert(name.clone())
        {
            return None;
        }
        // When OpenRC took note of it: that this one is up, or that it failed.
        let noted = ["failed", "started"].iter().find_map(|state| {
            let link = Path::new(openrc::STATE).join(state).join(&name);
            std::fs::symlink_metadata(link).ok()?.modified().ok()
        });
        // It notes nothing of a failed start by hand: then when it is seen.
        let noted = noted.unwrap_or_else(SystemTime::now);
        let now = unix_secs();
        Some(Event {
            id: short_hash(&format!("{SERVICE} {} {name} {how} {noted:?}", this_boot())),
            at: now,
            data: json!({ "service": name, "result": how, "failed_at": utc(now) }),
            cursor: None,
        })
    }
}

/// Whether a service is neither up nor on its way there.
fn not_up(name: &str) -> bool {
    !["started", "inactive", "starting"]
        .iter()
        .any(|state| openrc::is(name, state))
}

/// Whether OpenRC starts a service once another one is up, which is inactive
/// now. It keeps a link to it in a folder with the name of the other.
fn waits(name: &str) -> bool {
    let scheduled = Path::new(openrc::STATE).join("scheduled");
    openrc::names_in(&scheduled)
        .iter()
        .any(|other| std::fs::symlink_metadata(scheduled.join(other).join(name)).is_ok())
}

impl Source for Openrc {
    fn wakes(&self) -> Option<RawFd> {
        Some(self.watch.as_raw_fd())
    }

    fn due(&self) -> Option<Instant> {
        Some(self.due)
    }

    fn look(&mut self) -> Result<Vec<Event>, String> {
        self.folders();
        let mut events = Vec::new();
        let mut left = BTreeSet::new();
        for (folder, name) in noticed(&self.watch) {
            if self.started.contains(&folder) {
                self.told.remove(&name);
            } else if self.failed.contains(&folder) {
                events.extend(self.tell(name, "start-failed"));
            } else if self.starting.contains(&folder) && not_up(&name) {
                left.insert(name);
            }
        }
        if !left.is_empty() {
            std::thread::sleep(NOTED_AFTER);
        }
        for name in left {
            if not_up(&name) && !waits(&name) {
                events.extend(self.tell(name, "start-failed"));
            }
        }
        for name in openrc::names_in(&Path::new(openrc::STATE).join("failed")) {
            if !openrc::is(&name, "started") {
                events.extend(self.tell(name, "start-failed"));
            }
        }
        if self.due > Instant::now() {
            return Ok(events);
        }
        self.due = Instant::now() + CRASHES_EVERY;
        let crashed = match crashed_now() {
            Ok(crashed) => crashed,
            Err(_) if events.is_empty() => {
                return Err(
                    "OpenRC did not say whose program is gone. It is asked again in a minute."
                        .to_string(),
                )
            }
            Err(_) => return Ok(events),
        };
        // Up again without a new start: something brought its program back.
        self.told
            .retain(|name| crashed.contains(name) || !openrc::is(name, "started"));
        for name in &crashed {
            if self.unsure.contains(name) {
                events.extend(self.tell(name.clone(), "crashed"));
            }
        }
        self.unsure = crashed
            .into_iter()
            .filter(|name| !self.told.contains(name))
            .filter(|name| self.only.as_ref().is_none_or(|only| only == name))
            .collect();
        if !self.unsure.is_empty() {
            self.due = Instant::now() + SURE_AFTER;
        }
        Ok(events)
    }

    /// OpenRC does not say when a service failed, so there is no place to go on
    /// from: `system` says what is failed now.
    fn cursor(&mut self) -> Option<String> {
        None
    }

    fn holding(&mut self) -> Result<Vec<Event>, String> {
        Ok(std::mem::take(&mut self.held))
    }
}

// ----------------------------------------------------------------- the release

/// What `recupdate` writes, watched by the kernel.
struct Releases {
    context: Context,
    folder: PathBuf,
    watch: OwnedFd,
    /// The newest release that was told or was known before: the cursor.
    serial: u64,
    due: Option<Instant>,
}

impl Releases {
    fn new(asked: &Asked) -> Result<(Releases, bool), Wrong> {
        let mut releases = Releases {
            context: asked.context.clone(),
            folder: Programs::read(&asked.context).recupdate_state,
            watch: notices()?,
            serial: 0,
            due: Some(Instant::now()),
        };
        // First the watch, then the look: nothing is missed between them.
        watch_folder(&releases.watch, &releases.folder);
        let place = asked.cursor.as_ref().map(|cursor| cursor.parse::<u64>());
        let truncated = matches!(place, Some(Err(_)));
        releases.serial = match place {
            Some(Ok(serial)) => serial,
            _ => releases.known().ok().map_or(0, |(newest, _)| newest),
        };
        Ok((releases, truncated))
    }

    /// The newest release this computer knows, and the event for it when it is
    /// newer than the installed one.
    fn known(&self) -> Result<(u64, Option<Value>), Failure> {
        let op = OPS
            .iter()
            .find(|op| op.name == "release.known")
            .expect("it is in the table");
        let known = ops::read(op, &json!({}), &self.context)?;
        let installed = known["installed"]["serial"].as_u64().unwrap_or(0);
        // One that is only partly installed is no news: `system` names it.
        let Some(available) = tools::newer_release(&known)
            .filter(|available| available["serial"].as_u64() > Some(installed))
        else {
            return Ok((installed, None));
        };
        let serial = available["serial"].as_u64().unwrap_or(0);
        let version = available["version"].as_str().unwrap_or_default();
        let mut data = json!({
            "version": tools::plain_word(version, 40),
            "serial": serial,
            "installed_serial": installed,
        });
        let checked = known["check"]["checked_at"].as_str();
        if let Some(checked) = checked.and_then(tools::rfc3339) {
            data["checked_at"] = json!(utc(checked));
        }
        Ok((serial, Some(data)))
    }
}

impl Source for Releases {
    fn wakes(&self) -> Option<RawFd> {
        Some(self.watch.as_raw_fd())
    }

    fn due(&self) -> Option<Instant> {
        self.due
    }

    fn look(&mut self) -> Result<Vec<Event>, String> {
        self.due = None;
        noticed(&self.watch);
        watch_folder(&self.watch, &self.folder);
        let (serial, data) = self
            .known()
            .map_err(|_| "recupdate could not say how updates stand.".to_string())?;
        let Some(data) = data.filter(|_| serial > self.serial) else {
            return Ok(Vec::new());
        };
        self.serial = serial;
        Ok(vec![release(serial, data)])
    }

    fn cursor(&mut self) -> Option<String> {
        Some(self.serial.to_string())
    }

    fn holding(&mut self) -> Result<Vec<Event>, String> {
        let (serial, data) = self
            .known()
            .map_err(|_| "recupdate could not say how updates stand.".to_string())?;
        Ok(data
            .into_iter()
            .map(|data| {
                self.serial = self.serial.max(serial);
                release(serial, data)
            })
            .collect())
    }
}

/// The event of one newer release.
fn release(serial: u64, data: Value) -> Event {
    Event {
        id: format!("release-{serial}"),
        // When this computer says so: a release that is still the newest is
        // news for whoever was away, however old the check is.
        at: unix_secs(),
        data,
        cursor: Some(serial.to_string()),
    }
}

// ------------------------------------------------------------------ the disks

impl Source for Disks {
    fn wakes(&self) -> Option<RawFd> {
        None
    }

    fn due(&self) -> Option<Instant> {
        Some(self.due)
    }

    fn look(&mut self) -> Result<Vec<Event>, String> {
        Ok(Disks::look(self).into_iter().map(nearly_full).collect())
    }

    fn cursor(&mut self) -> Option<String> {
        None
    }

    fn holding(&mut self) -> Result<Vec<Event>, String> {
        Ok(Disks::holding(self).into_iter().map(nearly_full).collect())
    }
}

fn nearly_full(full: Full) -> Event {
    Event {
        id: short_hash(&format!("{DISK} {} {}", full.device, full.at)),
        at: full.at,
        data: full.data,
        cursor: None,
    }
}
