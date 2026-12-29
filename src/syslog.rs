//! The system's log where OpenRC runs the system: `/var/log/messages` and the
//! older files beside it, as BusyBox's syslogd writes them with `-t`. Behind the
//! feature `system`.
//!
//! ```text
//! Dec 24 02:42:23 HOST authpriv.info sshd-session[123]: Accepted password for x
//! ```
//!
//! The time is syslogd's own, in local time and without a year, and so are the
//! host and the importance's place in the line. Everything behind that, the
//! importance itself too, is what the sender said: any account may write there
//! under any name. No line can hold a second one, because syslogd makes a space
//! of each newline.
//!
//! The files are read from their end, one piece at a time, and no further than
//! the lines that were asked for.

use crate::openrc;
use crate::ops::system::{shortened, LogLine, LogQuery, PAGE};
use crate::ops::{bad_request, failed, Ctx};
use crate::run::unix_secs;
use crate::wire::Failure;
use std::collections::{BTreeSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::time::{Duration, Instant};

const LOG: &str = "/var/log/messages";
/// The most older files that syslogd keeps (`-b`).
const OLDER: usize = 99;
/// How much is read at once, and how much of one line is kept.
const PIECE: u64 = 64 * 1024;
const LONGEST: usize = 64 * 1024;
/// How long the lines are looked through for those that were asked for.
const PATIENCE: Duration = Duration::from_secs(20);
/// How far a line may be ahead of the one after it: the clock was set back
/// between them, or the time zone changed.
const SET_BACK: u64 = 2 * 24 * 60 * 60;
/// How much older than asked for a line has to be before the search ends: an
/// hour comes twice when summer time ends.
const TWICE: u64 = 3 * 60 * 60;

/// What a look into the log gives.
pub(crate) struct Found {
    /// Oldest first.
    pub(crate) lines: Vec<LogLine>,
    /// Where the search was given up, when it took too long.
    pub(crate) only_since: Option<u64>,
}

/// The lines that were asked for. `Err(Ok(_))` is why there is nothing to read
/// here, which is an answer too.
pub(crate) fn read(ctx: &Ctx, query: &LogQuery) -> Result<Found, Result<String, Failure>> {
    let since = query
        .since
        .as_deref()
        .map(moment)
        .transpose()
        .map_err(Err)?;
    let sender = query.unit.as_deref().map(Sender::of);
    let text = query.text.as_deref().map(|text| {
        // As journalctl does it: small letters fit capitals as well.
        let small = text.chars().all(|c| !c.is_uppercase());
        (text.to_string(), small)
    });
    let mut log = Backwards::open().map_err(Ok)?;
    let until = match &query.after {
        Some(cursor) => Some(log.find(cursor).map_err(Err)?),
        None => None,
    };
    if let Some(cursor) = &query.before {
        let place = log.find(cursor).map_err(Err)?;
        log.go_to(place);
    }

    let begun = Instant::now();
    let mut lines = VecDeque::new();
    let mut only_since = None;
    let mut looked = 0u32;
    while let Some(line) = log.next() {
        if until.is_some_and(|place| (place.inode, place.offset) == (line.inode, line.offset)) {
            break;
        }
        looked += 1;
        if looked.is_multiple_of(1024) && (begun.elapsed() > PATIENCE || ctx.late()) {
            only_since = Some(line.at);
            break;
        }
        if let Some(since) = since {
            if line.at + TWICE < since {
                break;
            }
            if line.at < since {
                continue;
            }
        }
        let said = Said::read(&line.bytes);
        if query
            .priority
            .is_some_and(|most| u16::from(said.priority) > most)
            || sender.as_ref().is_some_and(|sender| !sender.said(&said))
        {
            continue;
        }
        if let Some((wanted, small)) = &text {
            let holds = if *small {
                said.text.to_lowercase().contains(wanted.as_str())
            } else {
                said.text.contains(wanted.as_str())
            };
            if !holds {
                continue;
            }
        }
        lines.push_front(LogLine {
            cursor: format!("{:x}-{:x}-{:x}", line.inode, line.offset, line.at),
            at: line.at,
            priority: said.priority,
            unit: said.tag,
            text: shortened(said.text),
        });
        // Those right behind the cursor, or the newest.
        if until.is_some() {
            lines.truncate(PAGE);
        } else if lines.len() == PAGE {
            break;
        }
    }
    Ok(Found {
        lines: lines.into(),
        only_since,
    })
}

// ------------------------------------------------------------------- one line

/// What stands behind the time.
struct Said {
    /// 0 to 7.
    priority: u8,
    /// What the sender called itself, without its number.
    tag: Option<String>,
    text: String,
}

/// The time at the start of a line, as `Dec 24 02:42:23`.
type Stamp = [u8; 15];

fn stamp(line: &[u8]) -> Option<Stamp> {
    let stamp: Stamp = line.get(..15)?.try_into().ok()?;
    let digit = |at: usize| stamp[at].is_ascii_digit();
    (line.get(15) == Some(&b' ')
        && MONTHS.contains(&&stamp[..3])
        && (digit(4) || stamp[4] == b' ')
        && [5, 7, 8, 10, 11, 13, 14].into_iter().all(digit)
        && [(3, b' '), (6, b' '), (9, b':'), (12, b':')]
            .iter()
            .all(|(at, byte)| stamp[*at] == *byte))
    .then_some(stamp)
}

const MONTHS: [&[u8]; 12] = [
    b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
];

impl Said {
    fn read(line: &[u8]) -> Said {
        let all = |line: &[u8]| Said {
            priority: 6,
            tag: None,
            text: String::from_utf8_lossy(line).into_owned(),
        };
        if stamp(line).is_none() {
            return all(line);
        }
        // The host, the kind and importance, and what was said.
        let mut parts = line[16..].splitn(3, |byte| *byte == b' ');
        let (_, Some(kind), Some(said)) = (parts.next(), parts.next(), parts.next()) else {
            return all(&line[16..]);
        };
        let Some(priority) = std::str::from_utf8(kind).ok().and_then(importance) else {
            return all(&line[16..]);
        };
        let said = String::from_utf8_lossy(said);
        let (tag, text) = match said
            .split_once(": ")
            .or_else(|| Some((said.strip_suffix(':')?, "")))
        {
            Some((tag, text)) if !tag.is_empty() && !tag.contains(char::is_whitespace) => {
                let name = tag
                    .strip_suffix(']')
                    .and_then(|tag| tag.rsplit_once('['))
                    .filter(|(name, number)| {
                        !name.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
                    })
                    .map_or(tag, |(name, _)| name);
                (Some(name.chars().take(128).collect()), text)
            }
            _ => (None, &*said),
        };
        Said {
            priority,
            tag,
            text: text.to_string(),
        }
    }
}

/// `daemon.err` as a number from 0 to 7; `<N>` where syslogd has no name for it.
fn importance(kind: &str) -> Option<u8> {
    if let Some(number) = kind.strip_prefix('<') {
        let number: u32 = number.strip_suffix('>')?.parse().ok()?;
        return Some((number & 7) as u8);
    }
    Some(match kind.split_once('.')?.1 {
        "emerg" | "panic" => 0,
        "alert" => 1,
        "crit" => 2,
        "err" | "error" => 3,
        "warn" | "warning" => 4,
        "notice" => 5,
        "info" => 6,
        "debug" => 7,
        _ => return None,
    })
}

/// Whose lines were asked for.
struct Sender {
    name: String,
    programs: BTreeSet<String>,
}

impl Sender {
    fn of(unit: &str) -> Sender {
        let name = unit.strip_suffix(".service").unwrap_or(unit).to_string();
        let mut programs = openrc::programs(&name);
        if name == "recab-started" {
            programs.insert("recab".to_string());
        }
        programs.insert(name.clone());
        Sender { name, programs }
    }

    /// Whether a line is of this service by the name its sender gave: the
    /// service's, or that of one of its programs, also of a part of one, as
    /// `sshd-session`. Or it is OpenRC's own and names the service.
    fn said(&self, said: &Said) -> bool {
        let ours = |tag: &str| {
            self.programs.iter().any(|program| {
                tag.strip_prefix(program.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '/', '.']))
            })
        };
        let Some(tag) = said.tag.as_deref() else {
            return false;
        };
        // OpenRC calls a script by its path.
        if ours(tag)
            || tag
                .strip_prefix("/etc/init.d/")
                .is_some_and(|tag| tag == self.name)
        {
            return true;
        }
        match tag {
            "openrc" | "openrc-run" | "rc-service" | "start-stop-daemon" | "supervise-daemon" => {
                let part = |c: char| c.is_alphanumeric() || "_.-".contains(c);
                said.text
                    .split(|c| !part(c))
                    .any(|word| word.trim_end_matches('.') == self.name)
            }
            // A program that writes to the kernel's buffer: `[   12.3] recab: …`.
            "kernel" => {
                let text = said.text.trim_start();
                text.strip_prefix('[')
                    .and_then(|text| text.split_once("] "))
                    .map_or(text, |(_, text)| text)
                    .split_once(':')
                    .is_some_and(|(program, _)| ours(program))
            }
            _ => false,
        }
    }
}

// ------------------------------------------------------------------ the files

/// Where a line begins.
#[derive(Clone, Copy)]
struct Place {
    inode: u64,
    offset: u64,
    at: u64,
}

struct Line {
    inode: u64,
    offset: u64,
    /// Unix seconds.
    at: u64,
    bytes: Vec<u8>,
}

struct Part {
    file: File,
    inode: u64,
    /// Where what was not read yet ends.
    left: u64,
    /// When it was last written.
    written: u64,
}

/// The lines of the log, the newest first.
struct Backwards {
    /// The files that are not read to their start, the newest first.
    parts: VecDeque<Part>,
    /// What was read of the first of them, from `left` on, without the lines
    /// that were taken off its end.
    read: Vec<u8>,
    /// Behind the last newline of `read` stands the start of a line whose end is
    /// not written yet.
    unfinished: bool,
    clock: Clock,
}

impl Backwards {
    /// All files at once: whatever syslogd calls them after this, they are the
    /// same ones. An error is why there is no log here for this account.
    fn open() -> Result<Backwards, String> {
        let mut parts: VecDeque<Part> = VecDeque::new();
        for number in 0..=OLDER {
            let path = match number {
                0 => LOG.to_string(),
                _ => format!("{LOG}.{}", number - 1),
            };
            let opened = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY)
                .open(&path)
                .and_then(|file| Ok((file.metadata()?, file)));
            let (about, file) = match opened {
                Ok(opened) => opened,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied && number == 0 => {
                    return Err("this account may not read the log of this system. Only its administrators may, which are the accounts in the group `wheel`.".to_string());
                }
                // syslogd is between two names.
                Err(error) if error.kind() == io::ErrorKind::NotFound && number == 0 => continue,
                Err(_) => break,
            };
            if !about.is_file() {
                break;
            }
            // It got its next name while they were opened.
            if parts.iter().any(|part| part.inode == about.ino()) {
                continue;
            }
            parts.push_back(Part {
                file,
                inode: about.ino(),
                left: about.len(),
                written: u64::try_from(about.mtime()).unwrap_or(0),
            });
        }
        let newest = parts
            .front()
            .ok_or_else(|| format!("there is no log at {LOG} on this system."))?;
        let clock = Clock::before(newest.written.min(unix_secs()));
        Ok(Backwards {
            parts,
            read: Vec::new(),
            unfinished: true,
            clock,
        })
    }

    fn next(&mut self) -> Option<Line> {
        loop {
            let part = self.parts.front_mut()?;
            let newline = self.read.iter().rposition(|byte| *byte == b'\n');
            if newline.is_none() && part.left > 0 {
                let size = part.left.min(PIECE);
                let mut piece = vec![0u8; size as usize];
                let from = part.left - size;
                if part.file.read_exact_at(&mut piece, from).is_err() {
                    // Somebody cut it off.
                    self.next_file();
                    continue;
                }
                part.left = from;
                piece.append(&mut self.read);
                // Of a line without end its start is kept.
                piece.truncate(LONGEST + size as usize);
                self.read = piece;
                continue;
            }
            let (inode, from) = (part.inode, newline.map_or(0, |at| at + 1));
            let offset = part.left + from as u64;
            let bytes = self.read.split_off(from);
            let line = !std::mem::take(&mut self.unfinished) && !bytes.is_empty();
            // Before the clock goes on to the next file.
            let at = if line { self.clock.read(&bytes) } else { 0 };
            match newline {
                Some(at) => self.read.truncate(at),
                None => self.next_file(),
            }
            if !line {
                continue;
            }
            return Some(Line {
                inode,
                offset,
                at,
                bytes,
            });
        }
    }

    fn next_file(&mut self) {
        self.parts.pop_front();
        self.read.clear();
        self.unfinished = true;
        if let Some(part) = self.parts.front() {
            self.clock = Clock::before(self.clock.after.min(part.written));
        }
    }

    /// The place that a cursor names, where the same line still is.
    fn find(&self, cursor: &str) -> Result<Place, Failure> {
        let gone =
            || failed("The log has no line at that cursor any more. Read it without a cursor.");
        let mut numbers = cursor.split('-').map(|part| u64::from_str_radix(part, 16));
        let (Some(Ok(inode)), Some(Ok(offset)), Some(Ok(at)), None) = (
            numbers.next(),
            numbers.next(),
            numbers.next(),
            numbers.next(),
        ) else {
            return Err(gone());
        };
        let part = self
            .parts
            .iter()
            .find(|part| part.inode == inode)
            .ok_or_else(gone)?;
        // The end of the line before it, and its time.
        let mut there = [0u8; 17];
        let whole = match offset.checked_sub(1) {
            Some(before) => part.file.read_exact_at(&mut there, before),
            None => {
                there[0] = b'\n';
                part.file.read_exact_at(&mut there[1..], 0)
            }
        };
        let same = whole.is_ok()
            && there[0] == b'\n'
            && stamp(&there[1..]).is_none_or(|stamp| stamp == written_as(at));
        if same {
            Ok(Place { inode, offset, at })
        } else {
            Err(gone())
        }
    }

    /// Go on with the line before that place.
    fn go_to(&mut self, place: Place) {
        while self
            .parts
            .front()
            .is_some_and(|part| part.inode != place.inode)
        {
            self.parts.pop_front();
        }
        if let Some(part) = self.parts.front_mut() {
            part.left = place.offset;
        }
        self.read.clear();
        // What ends there is a newline, with nothing behind it.
        self.unfinished = true;
        self.clock = Clock::before(place.at);
    }
}

// ------------------------------------------------------------------- the time

/// Gives each line the year it does not have: the last one that does not put it
/// after the line that follows it in the log, or after the last writing of its
/// file.
struct Clock {
    /// When the line after this one was written, in Unix seconds.
    after: u64,
    /// `Dec 24 02`, and the second in which that hour began.
    hour: Option<([u8; 9], u64)>,
}

impl Clock {
    fn before(after: u64) -> Clock {
        Clock { after, hour: None }
    }

    fn read(&mut self, line: &[u8]) -> u64 {
        if let Some(at) = stamp(line).and_then(|stamp| self.of(&stamp)) {
            self.after = at;
        }
        self.after
    }

    fn of(&mut self, stamp: &Stamp) -> Option<u64> {
        let number = |from: usize| {
            stamp[from..from + 2]
                .iter()
                .filter(|byte| **byte != b' ')
                .fold(0, |number, byte| number * 10 + i32::from(byte - b'0'))
        };
        let rest = (number(10) * 60 + number(13)) as u64;
        let hour: [u8; 9] = stamp[..9].try_into().ok()?;
        if let Some((_, begun)) = self.hour.filter(|(known, _)| *known == hour) {
            return Some(begun + rest);
        }
        let month = MONTHS.iter().position(|month| *month == &stamp[..3])? as i32;
        let latest = self.after + SET_BACK;
        // Eight years without a line on a 29 February are the longest.
        let year = parts_of(latest).tm_year + 1900;
        let begun = (year - 8..=year)
            .rev()
            .filter_map(|year| local(year, month, number(4), number(7), 0, 0))
            .find(|begun| begun + rest <= latest)?;
        self.hour = Some((hour, begun));
        Some(begun + rest)
    }
}

fn parts_of(seconds: u64) -> libc::tm {
    unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        libc::localtime_r(&(seconds as libc::time_t), &mut parts);
        parts
    }
}

/// A moment by this computer's clock; None for a day that there is not.
/// `month` counts from 0.
fn local(year: i32, month: i32, day: i32, hour: i32, minute: i32, second: i32) -> Option<u64> {
    if day < 1
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    (parts.tm_year, parts.tm_mon, parts.tm_mday) = (year - 1900, month, day);
    (parts.tm_hour, parts.tm_min, parts.tm_sec) = (hour, minute, second);
    parts.tm_isdst = -1;
    let seconds = unsafe { libc::mktime(&mut parts) };
    // The 31 April would be the 1 May.
    (parts.tm_mon == month && parts.tm_mday == day)
        .then(|| u64::try_from(seconds).ok())
        .flatten()
}

/// A time as syslogd writes it.
fn written_as(seconds: u64) -> Stamp {
    let parts = parts_of(seconds);
    let mut stamp = [b' '; 15];
    let text = format!(
        "{} {:>2} {:02}:{:02}:{:02}",
        String::from_utf8_lossy(MONTHS[parts.tm_mon.clamp(0, 11) as usize]),
        parts.tm_mday,
        parts.tm_hour,
        parts.tm_min,
        parts.tm_sec
    );
    let length = text.len().min(15);
    stamp[..length].copy_from_slice(&text.as_bytes()[..length]);
    stamp
}

/// When this computer started, in Unix seconds, from the kernel.
pub(crate) fn started_at() -> Option<u64> {
    fs::read_to_string("/proc/stat")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("btime "))?
        .trim()
        .parse()
        .ok()
}

/// Public wrapper for parsing a human or relative time string into Unix seconds.
pub(crate) fn parse_moment(text: &str) -> Result<u64, Failure> {
    moment(text)
}

/// Summary of a backwards scan over `/var/log/messages*`.
pub(crate) struct ScanResult {
    pub(crate) timed_out: bool,
    pub(crate) only_since: Option<u64>,
    pub(crate) oldest_at: Option<u64>,
    pub(crate) newest_at: Option<u64>,
}

/// Stream lines backwards from `/var/log/messages*` for `summary`, `new`,
/// `lines(kind=...)`, `around` and `kept` on AcornOS.
/// Calls `on_line(at, priority, tag, text, cursor)` returning `false` to stop early.
pub(crate) fn scan(
    since: u64,
    until: Option<u64>,
    unit: Option<&str>,
    priority: Option<u16>,
    text: Option<&str>,
    deadline: Instant,
    mut on_line: impl FnMut(u64, u8, Option<&str>, &str, &str) -> bool,
) -> Result<ScanResult, Failure> {
    let mut log = match Backwards::open() {
        Ok(log) => log,
        Err(why) => return Err(failed(why)),
    };
    let sender = unit.map(Sender::of);
    let wanted = text.map(|t| {
        let small = t.chars().all(|c| !c.is_uppercase());
        (t.to_string(), small)
    });
    let mut oldest_at = None;
    let mut newest_at = None;
    let mut only_since = None;
    let mut timed_out = false;
    let mut looked = 0u32;

    while let Some(line) = log.next() {
        looked += 1;
        if looked.is_multiple_of(512) && Instant::now() >= deadline {
            timed_out = true;
            only_since = Some(line.at);
            break;
        }
        oldest_at = Some(oldest_at.map_or(line.at, |o: u64| o.min(line.at)));
        newest_at = Some(newest_at.map_or(line.at, |n: u64| n.max(line.at)));
        if let Some(u) = until {
            if line.at > u {
                continue;
            }
        }
        if since > 0 {
            if line.at + TWICE < since {
                break;
            }
            if line.at < since {
                continue;
            }
        }
        let said = Said::read(&line.bytes);
        if priority.is_some_and(|most| u16::from(said.priority) > most)
            || sender.as_ref().is_some_and(|s| !s.said(&said))
        {
            continue;
        }
        if let Some((needle, small)) = &wanted {
            let holds = if *small {
                said.text.to_lowercase().contains(needle.as_str())
            } else {
                said.text.contains(needle.as_str())
            };
            if !holds {
                continue;
            }
        }
        let cursor = format!("{:x}-{:x}-{:x}", line.inode, line.offset, line.at);
        if !on_line(line.at, said.priority, said.tag.as_deref(), &said.text, &cursor) {
            break;
        }
    }

    Ok(ScanResult {
        timed_out,
        only_since,
        oldest_at,
        newest_at,
    })
}

/// One syslog entry read by cursor.
pub(crate) struct OneLine {
    pub(crate) at: u64,
    pub(crate) priority: u8,
    pub(crate) tag: Option<String>,
    pub(crate) text: String,
}

/// Read a single syslog entry at `cursor`.
pub(crate) fn read_one(cursor: &str) -> Result<Option<OneLine>, Failure> {
    let log = match Backwards::open() {
        Ok(log) => log,
        Err(why) => return Err(failed(why)),
    };
    let place = log.find(cursor)?;
    let part = log
        .parts
        .iter()
        .find(|p| p.inode == place.inode)
        .ok_or_else(|| failed("The log has no line at that cursor any more."))?;
    let mut buf = vec![0u8; 4096];
    let n = part.file.read_at(&mut buf, place.offset).unwrap_or(0);
    if n == 0 {
        return Ok(None);
    }
    buf.truncate(n);
    if let Some(nl) = buf.iter().position(|b| *b == b'\n') {
        buf.truncate(nl);
    }
    if buf.is_empty() {
        return Ok(None);
    }
    let said = Said::read(&buf);
    Ok(Some(OneLine {
        at: place.at,
        priority: said.priority,
        tag: said.tag,
        text: said.text,
    }))
}

/// Total size and count of `/var/log/messages` and rotated files.
pub(crate) fn file_sizes() -> (u64, usize) {
    let mut total = 0u64;
    let mut count = 0usize;
    for number in 0..=OLDER {
        let path = match number {
            0 => LOG.to_string(),
            _ => format!("{LOG}.{}", number - 1),
        };
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => {
                total = total.saturating_add(meta.len());
                count += 1;
            }
            _ if number == 0 => continue,
            _ => break,
        }
    }
    (total, count)
}

/// Timestamp of the oldest readable line in `/var/log/messages*`.
pub(crate) fn oldest_timestamp() -> Option<u64> {
    let log = Backwards::open().ok()?;
    let oldest_part = log.parts.back()?;
    let mut buf = vec![0u8; 1024];
    let n = oldest_part.file.read_at(&mut buf, 0).ok()?;
    buf.truncate(n);
    if let Some(nl) = buf.iter().position(|b| *b == b'\n') {
        buf.truncate(nl);
    }
    let mut clock = Clock::before(oldest_part.written.min(unix_secs()));
    stamp(&buf).and_then(|s| clock.of(&s))
}

/// What was asked for as the first moment, in the ways that journalctl reads
/// one and people write one.
fn moment(text: &str) -> Result<u64, Failure> {
    let text = text.trim();
    let now = unix_secs();
    let midnight = |days: i32| {
        let parts = parts_of(now);
        // Noon is there every day, whatever the clock is set to.
        let noon = local(parts.tm_year + 1900, parts.tm_mon, parts.tm_mday, 12, 0, 0)?;
        let day = parts_of(noon.checked_sub(days as u64 * 86_400)?);
        local(day.tm_year + 1900, day.tm_mon, day.tm_mday, 0, 0, 0)
    };
    let found = match text {
        // The kernel's word for it, and no line of the log: those can be made up.
        "boot" => started_at(),
        "now" => Some(now),
        "today" => midnight(0),
        "yesterday" => midnight(1),
        _ => text
            .strip_prefix('@')
            .and_then(|seconds| seconds.split('.').next()?.parse().ok())
            .or_else(|| ago(text).map(|seconds| now.saturating_sub(seconds)))
            .or_else(|| day_and_hour(text)),
    };
    found.ok_or_else(|| {
        let shown: String = text.chars().filter(|c| !c.is_control()).take(64).collect();
        bad_request(format!("`{shown}` is no time that the log of this system can be read from. Give `boot` for this start of the computer, `-1h`, `yesterday`, `2026-12-15` or `2026-12-15 10:00`. An earlier start of the computer has no word of its own here: give its time."))
    })
}

/// `-1h30min` or `2 hours ago`, in seconds.
fn ago(text: &str) -> Option<u64> {
    let mut rest = match text.strip_prefix('-') {
        Some(rest) => rest,
        None => text.strip_suffix("ago")?,
    }
    .trim();
    let mut seconds = 0u64;
    while !rest.is_empty() {
        let (number, behind) = rest.split_at(rest.find(|c: char| !c.is_ascii_digit())?);
        let behind = behind.trim_start();
        let end = behind
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(behind.len());
        let each = match &behind[..end] {
            "s" | "sec" | "second" | "seconds" => 1,
            "m" | "min" | "minute" | "minutes" => 60,
            "h" | "hr" | "hour" | "hours" => 3600,
            "d" | "day" | "days" => 86_400,
            "w" | "week" | "weeks" => 7 * 86_400,
            "M" | "month" | "months" => 2_629_800,
            "y" | "year" | "years" => 31_557_600,
            _ => return None,
        };
        seconds = seconds.checked_add(number.parse::<u64>().ok()?.checked_mul(each)?)?;
        rest = behind[end..].trim_start();
    }
    (seconds > 0).then_some(seconds)
}

/// `2026-12-15`, `10:00`, both, or a time with its zone as recab writes it.
fn day_and_hour(text: &str) -> Option<u64> {
    if let Some((_, clock)) = text.split_once('T') {
        if clock.contains(['Z', '+', '-']) {
            return crate::tools::rfc3339(text);
        }
    }
    let (day, clock) = match text.split_once([' ', 'T']) {
        Some((day, clock)) => (day, clock.trim()),
        None if text.contains(':') => ("", text),
        None => (text, "00:00"),
    };
    let numbers = |text: &str, between: char| -> Option<Vec<i32>> {
        text.split(between)
            .map(|part| {
                let plain = !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
                plain.then(|| part.parse().ok()).flatten()
            })
            .collect()
    };
    let (year, month, day) = if day.is_empty() {
        let today = parts_of(unix_secs());
        (today.tm_year + 1900, today.tm_mon, today.tm_mday)
    } else {
        match numbers(day, '-')?[..] {
            [year, month, day] if (1970..3000).contains(&year) => (year, month - 1, day),
            _ => return None,
        }
    };
    match numbers(clock.split('.').next()?, ':')?[..] {
        [hour, minute] => local(year, month, day, hour, minute, 0),
        [hour, minute, second] => local(year, month, day, hour, minute, second),
        _ => None,
    }
}
