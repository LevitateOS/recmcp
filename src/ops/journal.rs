//! The system log for agents: summaries, comparisons across starts or times,
//! kind filtering, single-line metadata, surrounding context, retention views,
//! and bounded journald management (`logs.preview` and `logs.change`). Behind
//! the feature `system`.
//!
//! All heavy scans stream `journalctl --output=json` line-by-line with a hard
//! time limit (20 seconds), a bounded line buffer (64 KiB), and a bounded kind
//! table (2,000 entries), so a million-line journal cannot exhaust memory or
//! hang the server. Only journalctl options present in both systemd 257
//! (EmberOS) and 262 (LevitateOS) are used.
//!
//! On AcornOS (OpenRC / BusyBox syslogd), the reading views run from
//! [`crate::syslog`] without verified senders; `logs_change` is refused cleanly
//! because BusyBox syslogd has no drop-in config or per-service rate limit.

use crate::account::{euid, user_info};
use crate::grant::{note, root_alone, write_whole};
use crate::host::{self, Init};
use crate::ops::{
    bad_request, failed, tool, wrong, Answer, Argument, Call, Context, Ctx, Kind, Op, Prepared,
    Read, Single, Who, READ_LIMIT,
};
use crate::run::{self, unix_secs};
use crate::syslog;
use crate::wire::{Failure, FailureKind};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, File};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Hard wall-clock limit for one log read call.
pub(crate) const STREAM_LIMIT: Duration = Duration::from_secs(20);
/// Hard wall-clock limit for each side of `new` comparison.
const COMPARE_SIDE_LIMIT: Duration = Duration::from_secs(10);
/// Maximum distinct message kinds kept in memory during one call.
pub(crate) const MAX_KINDS: usize = 2_000;
/// Maximum distinct senders tracked in `kept`.
const MAX_SENDERS: usize = 2_000;
/// Maximum length of a single JSON line read from `journalctl`.
const MAX_LINE_BYTES: usize = 64 * 1024;
/// Maximum stderr bytes kept from a streaming `journalctl` process.
const MAX_STDERR_BYTES: usize = 64 * 1024;
/// Maximum lines returned by `lines` (with `kind`).
pub(crate) const KIND_LINES_LIMIT: usize = 200;
/// Maximum lines kept by `around`.
pub(crate) const AROUND_LIMIT: usize = 400;
/// Window considered "still going on" for summary output (10 minutes).
const RECENT_SECS: u64 = 10 * 60;
/// Maximum journald retention size accepted by `logs_change` (100 GiB).
const MAX_SIZE_BYTES: u64 = 100 * 1024 * 1024 * 1024;
/// Minimum journald retention size accepted by `logs_change` (1 MiB).
const MIN_SIZE_BYTES: u64 = 1024 * 1024;
/// Maximum days accepted by `logs_change`.
const MAX_DAYS: u64 = 3650;
/// Bounds for per-service burst limit in 30 seconds.
const MIN_BURST: u64 = 10;
const MAX_BURST: u64 = 100_000;
/// Maximum length of `why` comment written into drop-in files.
const MAX_WHY_BYTES: usize = 300;
/// Maximum bytes kept for a sample message string.
const SAMPLE_BYTES: usize = 512;

/// The ONLY two file names `logs.change` may write or remove.
pub(crate) const JOURNALD_DROPIN_DIR: &str = "/etc/systemd/journald.conf.d";
pub(crate) const JOURNALD_DROPIN: &str = "/etc/systemd/journald.conf.d/60-recmcp.conf";
pub(crate) const SYSTEM_UNITS_DIR: &str = "/etc/systemd/system";
pub(crate) const UNIT_DROPIN_FILE: &str = "60-recmcp-log.conf";

/// Units that `logs_change limit/unlimit` refuses to modify so an agent cannot
/// silence recmcp's own helper, the journal, audit, or core IPC.
const PROTECTED_PREFIXES: &[&str] = &[
    "systemd-",
    "audit",
    "rec",
    "dbus.",
    "dbus-broker",
    "dbus-daemon",
    "messagebus",
    "rsyslog",
    "syslog",
];

// ----------------------------------------------------------------- operations

pub static OPS: &[Op] = &[
    Op {
        name: "logs.preview",
        arguments: &[
            Argument::new("action", CHANGE_ACTION),
            Argument::new("size", SIZE_ARG).optional(),
            Argument::new("days", DAYS_ARG).optional(),
            Argument::new("service", LIMIT_UNIT_ARG).optional(),
            Argument::new("lines", BURST_ARG).optional(),
            Argument::new("why", WHY_ARG),
        ],
        who: Who::Person,
        answer: Answer::Json,
        changes: false,
        build,
    },
    Op {
        name: "logs.change",
        arguments: &[
            Argument::new("action", CHANGE_ACTION),
            Argument::new("size", SIZE_ARG).optional(),
            Argument::new("days", DAYS_ARG).optional(),
            Argument::new("service", LIMIT_UNIT_ARG).optional(),
            Argument::new("lines", BURST_ARG).optional(),
            Argument::new("why", WHY_ARG),
        ],
        who: Who::Root,
        answer: Answer::Json,
        changes: true,
        build,
    },
];

const CHANGE_ACTION: Kind = Kind::Other(check_action);
const SIZE_ARG: Kind = Kind::Other(check_size);
const DAYS_ARG: Kind = Kind::Other(check_days);
const LIMIT_UNIT_ARG: Kind = Kind::Other(check_limit_unit);
const BURST_ARG: Kind = Kind::Other(check_burst);
const WHY_ARG: Kind = Kind::Other(check_why);

fn check_action(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    match value.as_str() {
        Some(a @ ("keep" | "limit" | "unlimit" | "clean_up")) => Ok(Value::String(a.into())),
        _ => Err(wrong(
            op,
            argument,
            "`keep`, `limit`, `unlimit` or `clean_up`",
        )),
    }
}

fn check_size(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| wrong(op, argument, "a size such as `500M`, `2G` or `default`"))?;
    if text == "default" {
        return Ok(Value::String("default".into()));
    }
    let (normalized, _) = valid_size(text)?;
    Ok(Value::String(normalized))
}

fn check_days(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let n = value
        .as_u64()
        .ok_or_else(|| wrong(op, argument, "a whole number of days from 1 to 3650"))?;
    Ok(Value::from(valid_days(n)?))
}

fn check_limit_unit(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| wrong(op, argument, "a service unit name such as `nginx.service`"))?;
    Ok(Value::String(valid_limit_unit(text)?))
}

fn check_burst(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let n = value
        .as_u64()
        .ok_or_else(|| wrong(op, argument, "a line count from 10 to 100000 per 30 seconds"))?;
    Ok(Value::from(valid_burst(n)?))
}

fn check_why(op: &Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let text = value
        .as_str()
        .ok_or_else(|| wrong(op, argument, "a short one-line reason"))?;
    Ok(Value::String(valid_why(text)?))
}

fn build(call: &Call, _context: &Context) -> Result<Prepared, Failure> {
    let action = call.text("action").unwrap_or_default().to_string();
    let size = call.text("size").map(str::to_string);
    let raw_args = call.args();
    let days = raw_args.get("days").and_then(Value::as_u64);
    let service = call.text("service").map(str::to_string);
    let lines = raw_args.get("lines").and_then(Value::as_u64);
    let why = call.text("why").unwrap_or_default().to_string();

    validate_combination(&action, size.as_deref(), days, service.as_deref(), lines)?;

    match call.name() {
        "logs.preview" => Ok(Prepared::Read(Read::own(PreviewOp {
            action,
            size,
            days,
            service,
            lines,
            why,
        }))),
        "logs.change" => {
            if host::init() == Init::Openrc {
                return Err(Failure::new(
                    FailureKind::Refused,
                    "This system uses BusyBox syslogd, which has no journald settings or per-service limits. `logs_change` is not supported here.",
                ));
            }
            let mut argv = vec![
                crate::program().display().to_string(),
                "logs-change".to_string(),
                format!("--action={action}"),
                format!("--why={why}"),
            ];
            if let Some(s) = &size {
                argv.push(format!("--size={s}"));
            }
            if let Some(d) = days {
                argv.push(format!("--days={d}"));
            }
            if let Some(svc) = &service {
                argv.push(format!("--service={svc}"));
            }
            if let Some(l) = lines {
                argv.push(format!("--lines={l}"));
            }
            Ok(Prepared::Read(Read::one(
                Single::JsonOrText,
                argv,
                READ_LIMIT,
            )))
        }
        other => Err(bad_request(format!("`{other}` has no journal operation."))),
    }
}

#[derive(Debug)]
struct PreviewOp {
    action: String,
    size: Option<String>,
    days: Option<u64>,
    service: Option<String>,
    lines: Option<u64>,
    why: String,
}

impl crate::ops::Own for PreviewOp {
    fn compose(&self, _ctx: &Ctx) -> Result<Value, Failure> {
        preview_change(
            &self.action,
            self.size.as_deref(),
            self.days,
            self.service.as_deref(),
            self.lines,
            &self.why,
        )
    }
}

// ------------------------------------------------------------ strict checking

/// Exactly 8 lowercase hex characters.
pub(crate) fn valid_kind_id(s: &str) -> bool {
    s.len() == 8 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Parse and validate a journald size string (`500M`, `2G`, `1024K`).
/// Case-insensitive suffix normalized to uppercase. Range: 1 MiB..=100 GiB.
pub(crate) fn valid_size(raw: &str) -> Result<(String, u64), Failure> {
    if raw.is_empty() || raw.len() > 24 || raw.starts_with('-') {
        return Err(bad_request(format!(
            "`{}` is not a valid size. Use a number followed by K, M or G, such as `500M` or `2G`.",
            shown(raw)
        )));
    }
    let (digits, suffix) = raw.split_at(raw.len() - 1);
    if digits.is_empty()
        || digits.starts_with('0')
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(bad_request(format!(
            "`{}` is not a valid size. Use a positive whole number followed by K, M or G, such as `500M` or `2G`.",
            shown(raw)
        )));
    }
    let unit = suffix.chars().next().unwrap_or(' ').to_ascii_uppercase();
    let mult: u64 = match unit {
        'K' => 1024,
        'M' => 1024 * 1024,
        'G' => 1024 * 1024 * 1024,
        _ => {
            return Err(bad_request(format!(
                "`{}` is not a valid size. End it with `K`, `M` or `G`, such as `500M` or `2G`.",
                shown(raw)
            )));
        }
    };
    let n: u64 = digits
        .parse()
        .map_err(|_| bad_request(format!("`{}` is too large.", shown(raw))))?;
    let bytes = n
        .checked_mul(mult)
        .ok_or_else(|| bad_request(format!("`{}` is too large.", shown(raw))))?;
    if !(MIN_SIZE_BYTES..=MAX_SIZE_BYTES).contains(&bytes) {
        return Err(bad_request(
            "Size must be between 1M and 100G (1 MiB to 100 GiB).",
        ));
    }
    Ok((format!("{n}{unit}"), bytes))
}

/// Parse a journald config size (accepts `K`, `M`, `G`, `T`, `P`, `E` or plain bytes).
fn parse_journald_bytes(raw: &str) -> Option<u64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let last = s.chars().last()?;
    let (num, mult) = if last.is_ascii_digit() {
        (s, 1u64)
    } else {
        let m = match last.to_ascii_uppercase() {
            'B' => 1u64,
            'K' => 1024,
            'M' => 1024 * 1024,
            'G' => 1024 * 1024 * 1024,
            'T' => 1024u64.pow(4),
            _ => return None,
        };
        (&s[..s.len() - last.len_utf8()], m)
    };
    num.trim().parse::<u64>().ok()?.checked_mul(mult)
}

pub(crate) fn valid_days(n: u64) -> Result<u64, Failure> {
    if !(1..=MAX_DAYS).contains(&n) {
        return Err(bad_request(format!(
            "`days` must be between 1 and {MAX_DAYS}."
        )));
    }
    Ok(n)
}

pub(crate) fn valid_burst(n: u64) -> Result<u64, Failure> {
    if n == 0 {
        return Err(bad_request(
            "`lines` cannot be 0, because 0 turns off rate limiting. Use `action` `unlimit` to remove a limit.",
        ));
    }
    if !(MIN_BURST..=MAX_BURST).contains(&n) {
        return Err(bad_request(format!(
            "`lines` must be between {MIN_BURST} and {MAX_BURST} per 30 seconds."
        )));
    }
    Ok(n)
}

pub(crate) fn valid_why(raw: &str) -> Result<String, Failure> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(bad_request("`why` is required and cannot be empty."));
    }
    if trimmed.len() > MAX_WHY_BYTES {
        return Err(bad_request(format!(
            "`why` must be at most {MAX_WHY_BYTES} bytes."
        )));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}'))
    {
        return Err(bad_request(
            "`why` must be one plain line without newlines, tabs or control characters.",
        ));
    }
    Ok(trimmed.to_string())
}

/// Strictly validate and normalize a systemd service unit name for drop-ins.
/// Rejects path separators, `..`, leading `.`/`-`, non-service suffixes, and
/// protected system/logging units.
pub(crate) fn valid_limit_unit(raw: &str) -> Result<String, Failure> {
    let candidate = if raw.ends_with(".service") {
        raw.to_string()
    } else if raw.contains('.') {
        // Don't silently turn `foo.timer` or `foo.socket` into `foo.timer.service`.
        // Note: service names can contain dots like `org.gnome.foo`, so allow appending
        // only when there is no known non-service unit suffix.
        const OTHER_SUFFIXES: &[&str] = &[
            ".socket", ".target", ".timer", ".mount", ".automount", ".swap", ".device", ".path",
            ".slice", ".scope",
        ];
        if OTHER_SUFFIXES.iter().any(|suf| raw.ends_with(suf)) {
            return Err(bad_request(format!(
                "`{}` is not a `.service` unit.",
                shown(raw)
            )));
        }
        format!("{raw}.service")
    } else {
        format!("{raw}.service")
    };
    let stem = candidate.strip_suffix(".service").unwrap_or("");
    if stem.is_empty()
        || candidate.len() > 200
        || candidate.starts_with('.')
        || candidate.starts_with('-')
        || candidate.contains('/')
        || candidate.contains('\\')
        || candidate.contains("..")
        || !candidate
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@._:-+".contains(&b))
    {
        return Err(bad_request(format!(
            "`{}` is not a valid service unit name.",
            shown(raw)
        )));
    }
    if PROTECTED_PREFIXES
        .iter()
        .any(|prefix| candidate.starts_with(prefix))
    {
        return Err(Failure::new(
            FailureKind::Refused,
            format!(
                "`{candidate}` is a protected system or logging service, so its log limit cannot be changed here."
            ),
        ));
    }
    Ok(candidate)
}

fn validate_combination(
    action: &str,
    size: Option<&str>,
    days: Option<u64>,
    service: Option<&str>,
    lines: Option<u64>,
) -> Result<(), Failure> {
    match action {
        "keep" => {
            if size.is_none() && days.is_none() {
                return Err(bad_request(
                    "`keep` needs `size` (such as `500M`, `2G` or `default`), `days`, or both.",
                ));
            }
            if size == Some("default") && days.is_some() {
                return Err(bad_request(
                    "Use `size` `default` alone to remove recmcp's retention override, without `days`.",
                ));
            }
            if service.is_some() || lines.is_some() {
                return Err(bad_request("`service` and `lines` are only for `limit`/`unlimit`."));
            }
        }
        "limit" => {
            if service.is_none() || lines.is_none() {
                return Err(bad_request(
                    "`limit` needs both `service` and `lines` (10 to 100000 per 30 seconds).",
                ));
            }
            if size.is_some() || days.is_some() {
                return Err(bad_request("`size` and `days` are only for `keep`/`clean_up`."));
            }
        }
        "unlimit" => {
            if service.is_none() {
                return Err(bad_request("`unlimit` needs `service`."));
            }
            if size.is_some() || days.is_some() || lines.is_some() {
                return Err(bad_request("`unlimit` takes only `service` and `why`."));
            }
        }
        "clean_up" => {
            if size.is_none() && days.is_none() {
                return Err(bad_request(
                    "`clean_up` needs `size` (such as `200M`), `days`, or both.",
                ));
            }
            if size == Some("default") {
                return Err(bad_request(
                    "`clean_up` needs a concrete `size` such as `200M`, not `default`.",
                ));
            }
            if service.is_some() || lines.is_some() {
                return Err(bad_request("`service` and `lines` are only for `limit`/`unlimit`."));
            }
        }
        other => {
            return Err(bad_request(format!(
                "`{}` is not a valid action. Use `keep`, `limit`, `unlimit` or `clean_up`.",
                shown(other)
            )));
        }
    }
    Ok(())
}

/// Time specification parsed strictly before being passed to `journalctl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TimeSpec {
    Boot,
    /// Relative earlier boot index: `-1` for `previous`, `-N` for `start:-N`.
    BootOffset(u32),
    /// A safe time string passed directly as `--since=<val>`.
    Since(String),
}

pub(crate) fn valid_time_spec(raw: &str) -> Result<TimeSpec, Failure> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 64 {
        return Err(bad_request(format!("`{}` is not a valid time.", shown(raw))));
    }
    if s.chars()
        .any(|c| c.is_control() || matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}'))
    {
        return Err(bad_request(format!("`{}` is not a valid time.", shown(raw))));
    }
    if s == "boot" {
        return Ok(TimeSpec::Boot);
    }
    if s == "previous" {
        return Ok(TimeSpec::BootOffset(1));
    }
    if let Some(rest) = s.strip_prefix("start:-") {
        let n: u32 = rest
            .parse()
            .ok()
            .filter(|n| (1..=1000).contains(n))
            .ok_or_else(|| {
                bad_request(format!(
                    "`{}` is not a valid start offset. Use `previous` or `start:-N` (1 to 1000).",
                    shown(raw)
                ))
            })?;
        return Ok(TimeSpec::BootOffset(n));
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" :.+@-".contains(&b))
    {
        return Err(bad_request(format!("`{}` is not a valid time.", shown(raw))));
    }
    Ok(TimeSpec::Since(s.to_string()))
}

pub(crate) fn valid_cursor(raw: &str) -> Result<String, Failure> {
    if raw.is_empty()
        || raw.len() > 512
        || raw.starts_with('-')
        || !raw.bytes().all(|b| b > b' ' && b < 0x7f)
    {
        return Err(bad_request(format!(
            "`{}` is not a valid cursor.",
            shown(raw)
        )));
    }
    Ok(raw.to_string())
}

/// Heuristic to distinguish a log mark/cursor from a time string for `around` / `at`.
pub(crate) fn is_cursor(s: &str, openrc: bool) -> bool {
    if openrc {
        let mut parts = s.split('-');
        let (Some(a), Some(b), Some(c), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        let is_hex = |p: &str| !p.is_empty() && p.bytes().all(|x| x.is_ascii_hexdigit());
        if !is_hex(a) || !is_hex(b) || !is_hex(c) {
            return false;
        }
        u64::from_str_radix(c, 16).is_ok_and(|ts| ts >= 1_000_000_000)
    } else {
        s.starts_with("s=") || s.contains(";i=")
    }
}

/// Validate a service name passed to reading filters (permissive enough for
/// user units or systemd units, strict against option injection).
pub(crate) fn valid_filter_unit(raw: &str) -> Result<String, Failure> {
    if !crate::ops::system::unit_name(raw) {
        return Err(bad_request(format!("`{}` is not a valid unit.", shown(raw))));
    }
    Ok(raw.to_string())
}

fn shown(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(64)
        .collect()
}

// -------------------------------------------------- kind normalization & IDs

/// Decode a journald JSON field that may be either a UTF-8 string or a byte
/// array (which journalctl emits when a message contains control characters or
/// invalid UTF-8).
pub(crate) fn decode_field(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(bytes)) => {
            let raw: Vec<u8> = bytes
                .iter()
                .filter_map(Value::as_u64)
                .map(|b| b as u8)
                .collect();
            String::from_utf8_lossy(&raw).into_owned()
        }
        _ => String::new(),
    }
}

/// Verified sender identification from journald fields.
/// Returns `(sender_label, verified)`.
pub(crate) fn sender_of(entry: &Map<String, Value>) -> (String, bool) {
    let field = |k: &str| {
        let s = decode_field(entry.get(k));
        (!s.is_empty()).then_some(s)
    };
    if let Some(u) = field("_SYSTEMD_USER_UNIT") {
        return (format!("{u} (user)"), true);
    }
    if let Some(u) = field("_SYSTEMD_UNIT") {
        return (u, true);
    }
    if field("_TRANSPORT").as_deref() == Some("kernel") {
        return ("kernel".to_string(), true);
    }
    if let Some(c) = field("_COMM") {
        return (c, true);
    }
    if let Some(s) = field("SYSLOG_IDENTIFIER") {
        return (s, false);
    }
    ("-".to_string(), false)
}

/// Extract a compact cursor mark (`s=...;i=...`) for display on each line.
pub(crate) fn short_mark(cursor: &str) -> String {
    if host::init() == Init::Openrc {
        return cursor.to_string();
    }
    let mut s_part = None;
    let mut i_part = None;
    for part in cursor.split(';') {
        if part.starts_with("s=") {
            s_part = Some(part);
        } else if part.starts_with("i=") {
            i_part = Some(part);
        }
    }
    match (s_part, i_part) {
        (Some(s), Some(i)) => format!("{s};{i}"),
        _ => cursor.to_string(),
    }
}

/// Linear-time message masking for grouping identical kinds without regex.
/// Replaces `/proc/...`, `/run/user/...`, ISO dates, times, IPv4/IPv6/MAC
/// addresses, UUIDs, `0x...`, long hex words (>=8 chars with a digit), and
/// plain integers.
pub(crate) fn mask_message(msg: &str) -> String {
    let bytes = msg.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len.min(256));
    let mut i = 0usize;
    let mut last_space = true;

    let push_space = |out: &mut String, last_space: &mut bool| {
        if !*last_space && out.len() < 256 {
            out.push(' ');
            *last_space = true;
        }
    };
    let push_token = |out: &mut String, last_space: &mut bool, tok: &str| {
        if out.len() < 256 {
            out.push_str(tok);
            *last_space = false;
        }
    };

    while i < len && out.len() < 256 {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            push_space(&mut out, &mut last_space);
            i += 1;
            continue;
        }
        // /proc/<rest> or /run/user/<rest>
        if b == b'/' {
            let rest = &bytes[i..];
            if rest.starts_with(b"/proc/") {
                push_token(&mut out, &mut last_space, "/proc/*");
                while i < len && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                continue;
            }
            if rest.starts_with(b"/run/user/") {
                push_token(&mut out, &mut last_space, "/run/user/*");
                while i < len && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                continue;
            }
        }
        // 0x<hex>
        if b == b'0' && i + 2 < len && matches!(bytes[i + 1], b'x' | b'X') && bytes[i + 2].is_ascii_hexdigit() {
            push_token(&mut out, &mut last_space, "<HEX>");
            i += 2;
            while i < len && bytes[i].is_ascii_hexdigit() {
                i += 1;
            }
            continue;
        }
        // Scan a word of characters that could form a date, time, IP, MAC, UUID, hex, or number.
        if b.is_ascii_hexdigit() {
            let start = i;
            // Check ISO date YYYY-MM-DD
            if i + 10 <= len
                && bytes[i..i + 4].iter().all(|c| c.is_ascii_digit())
                && bytes[i + 4] == b'-'
                && bytes[i + 5..i + 7].iter().all(|c| c.is_ascii_digit())
                && bytes[i + 7] == b'-'
                && bytes[i + 8..i + 10].iter().all(|c| c.is_ascii_digit())
                && (i + 10 == len || !bytes[i + 10].is_ascii_alphanumeric())
            {
                push_token(&mut out, &mut last_space, "<T>");
                i += 10;
                continue;
            }
            // Check UUID 8-4-4-4-12
            if i + 36 <= len
                && bytes[i + 8] == b'-'
                && bytes[i + 13] == b'-'
                && bytes[i + 18] == b'-'
                && bytes[i + 23] == b'-'
                && bytes[i..i + 36]
                    .iter()
                    .enumerate()
                    .all(|(k, c)| matches!(k, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
            {
                push_token(&mut out, &mut last_space, "<HEX>");
                i += 36;
                continue;
            }
            // Check time HH:MM:SS(.frac)?
            if i + 8 <= len
                && bytes[i..i + 2].iter().all(|c| c.is_ascii_digit())
                && bytes[i + 2] == b':'
                && bytes[i + 3..i + 5].iter().all(|c| c.is_ascii_digit())
                && bytes[i + 5] == b':'
                && bytes[i + 6..i + 8].iter().all(|c| c.is_ascii_digit())
                && (i + 8 == len || !bytes[i + 8].is_ascii_alphanumeric())
            {
                push_token(&mut out, &mut last_space, "<T>");
                i += 8;
                if i < len && bytes[i] == b'.' {
                    let frac_start = i + 1;
                    let mut j = frac_start;
                    while j < len && bytes[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j > frac_start {
                        i = j;
                    }
                }
                continue;
            }
            // Check IPv4 d.d.d.d (optional /prefix or :port)
            if let Some(end) = match_ipv4(&bytes[i..]) {
                push_token(&mut out, &mut last_space, "<ADDR>");
                i += end;
                continue;
            }
            // Check MAC xx:xx:xx:xx:xx:xx
            if i + 17 <= len
                && (0..6).all(|g| {
                    let off = i + g * 3;
                    bytes[off].is_ascii_hexdigit()
                        && bytes[off + 1].is_ascii_hexdigit()
                        && (g == 5 || bytes[off + 2] == b':')
                })
                && (i + 17 == len || !bytes[i + 17].is_ascii_alphanumeric())
            {
                push_token(&mut out, &mut last_space, "<ADDR>");
                i += 17;
                continue;
            }
            // Check IPv6-like token (contains `:` with hex groups, at least 2 colons)
            if let Some(end) = match_ipv6(&bytes[i..]) {
                push_token(&mut out, &mut last_space, "<ADDR>");
                i += end;
                continue;
            }
            // Plain integer or long hex word (len >= 8 with at least one digit)
            let mut j = i;
            let mut has_digit = false;
            let mut has_alpha_hex = false;
            while j < len && bytes[j].is_ascii_hexdigit() {
                if bytes[j].is_ascii_digit() {
                    has_digit = true;
                } else {
                    has_alpha_hex = true;
                }
                j += 1;
            }
            let word_ends = j == len || !bytes[j].is_ascii_alphanumeric();
            if word_ends && has_digit && !has_alpha_hex {
                push_token(&mut out, &mut last_space, "<N>");
                i = j;
                continue;
            }
            if word_ends && has_digit && has_alpha_hex && (j - start) >= 8 {
                push_token(&mut out, &mut last_space, "<HEX>");
                i = j;
                continue;
            }
            // Not a maskable token; copy literal alphanumeric run (safe UTF-8).
            let mut k = i;
            while k < len && bytes[k].is_ascii_alphanumeric() {
                k += 1;
            }
            let chunk = &msg[start..k];
            push_token(&mut out, &mut last_space, chunk);
            i = k;
            continue;
        }
        // Copy one UTF-8 char.
        let ch = msg[i..].chars().next().unwrap_or(' ');
        if out.len() + ch.len_utf8() <= 256 {
            out.push(ch);
            last_space = false;
        }
        i += ch.len_utf8();
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

fn match_ipv4(bytes: &[u8]) -> Option<usize> {
    let mut i = 0usize;
    for part in 0..4 {
        let start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() && i - start < 3 {
            i += 1;
        }
        if i == start {
            return None;
        }
        let val: u16 = std::str::from_utf8(&bytes[start..i]).ok()?.parse().ok()?;
        if val > 255 {
            return None;
        }
        if part < 3 {
            if bytes.get(i) != Some(&b'.') {
                return None;
            }
            i += 1;
        }
    }
    // Optional /prefix or :port
    if let Some(&sep @ (b'/' | b':')) = bytes.get(i) {
        let mut j = i + 1;
        while j < bytes.len() && bytes[j].is_ascii_digit() && j - (i + 1) < 5 {
            j += 1;
        }
        if j > i + 1 {
            let max = if sep == b'/' { 32 } else { 65535 };
            if std::str::from_utf8(&bytes[i + 1..j])
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .is_some_and(|v| v <= max)
            {
                i = j;
            }
        }
    }
    if bytes.get(i).is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'.') {
        return None;
    }
    Some(i)
}

fn match_ipv6(bytes: &[u8]) -> Option<usize> {
    let mut i = 0usize;
    let mut colons = 0usize;
    let mut has_hex = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b':' {
            colons += 1;
            i += 1;
        } else if b.is_ascii_hexdigit() {
            has_hex = true;
            i += 1;
        } else {
            break;
        }
    }
    if colons >= 2 && has_hex && i >= 6 {
        // Optional /prefix
        if bytes.get(i) == Some(&b'/') {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() && j - (i + 1) < 4 {
                j += 1;
            }
            if j > i + 1 {
                i = j;
            }
        }
        return Some(i);
    }
    None
}

/// Deterministic 8-char lowercase hex ID for a message kind.
/// Shared between `logs` reading views and `events::log_new_error`.
pub(crate) fn kind_id(sender: &str, priority: u8, message_id: &str, message: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(sender.as_bytes());
    hasher.update([0u8, priority, 0u8]);
    if !message_id.is_empty() {
        hasher.update(b"mid:");
        hasher.update(message_id.as_bytes());
    } else {
        let masked = mask_message(message);
        hasher.update(b"msg:");
        hasher.update(masked.as_bytes());
    }
    let digest = hasher.finalize();
    format!(
        "{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3]
    )
}

/// Escape text as a literal regex for `journalctl --grep`.
fn literal_regex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\^$|?*+()[]{}.".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn truncate_utf8(mut s: String, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s.push('…');
    s
}

// -------------------------------------------- bounded-memory journalctl stream

struct StreamResult {
    partial: bool,
    timed_out: bool,
    stderr: String,
    exit_code: i32,
}

/// Spawn `journalctl` and invoke `on_line` for each JSON line on stdout without
/// buffering the entire output in memory. Enforces `deadline`, 64 KiB line cap,
/// 64 KiB stderr cap, and kills the whole process group on timeout or early stop.
fn stream_journal(
    args: &[String],
    deadline: Instant,
    mut on_line: impl FnMut(&Map<String, Value>) -> bool,
) -> Result<StreamResult, Failure> {
    let program = tool("journalctl");
    let mut child: Child = Command::new(&program)
        .args(args)
        .current_dir("/")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| failed(format!("`journalctl` could not be started: {e}")))?;
    let pgid = child.id() as i32;
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let out_fd = stdout.as_raw_fd();
    let err_fd = stderr.as_raw_fd();
    for fd in [out_fd, err_fd] {
        unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
    }

    let mut line_buf: Vec<u8> = Vec::with_capacity(4096);
    let mut skip_line = false;
    let mut err_buf: Vec<u8> = Vec::new();
    let mut out_open = true;
    let mut err_open = true;
    let mut stop_early = false;
    let mut timed_out = false;
    let mut exited = None;
    let mut read_buf = [0u8; 32 * 1024];

    loop {
        if Instant::now() >= deadline {
            timed_out = true;
            break;
        }
        if stop_early {
            break;
        }
        if exited.is_none() {
            if let Ok(Some(status)) = child.try_wait() {
                exited = Some(status);
            }
        }
        if exited.is_some() && !out_open && !err_open {
            break;
        }
        let left_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .clamp(1, 50) as i32;
        let mut polls = [
            libc::pollfd {
                fd: if out_open { out_fd } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if err_open { err_fd } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let ready = unsafe { libc::poll(polls.as_mut_ptr(), 2, left_ms) };
        if ready > 0 {
            if polls[0].revents != 0 {
                // Drain up to 1 MiB per poll tick so we re-check deadline promptly.
                let mut taken = 0usize;
                while taken < 1024 * 1024 {
                    let n = unsafe {
                        libc::read(out_fd, read_buf.as_mut_ptr().cast(), read_buf.len())
                    };
                    if n == 0 {
                        out_open = false;
                        break;
                    }
                    if n < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        if err.kind() == io::ErrorKind::WouldBlock {
                            break;
                        }
                        out_open = false;
                        break;
                    }
                    let chunk = &read_buf[..n as usize];
                    taken += chunk.len();
                    let mut pos = 0usize;
                    while pos < chunk.len() {
                        if let Some(nl) = chunk[pos..].iter().position(|b| *b == b'\n') {
                            let part = &chunk[pos..pos + nl];
                            if !skip_line && line_buf.len() + part.len() <= MAX_LINE_BYTES {
                                line_buf.extend_from_slice(part);
                                if let Ok(Value::Object(map)) =
                                    serde_json::from_slice::<Value>(&line_buf)
                                {
                                    if !on_line(&map) {
                                        stop_early = true;
                                        break;
                                    }
                                }
                            }
                            line_buf.clear();
                            skip_line = false;
                            pos += nl + 1;
                        } else {
                            let part = &chunk[pos..];
                            if !skip_line {
                                if line_buf.len() + part.len() <= MAX_LINE_BYTES {
                                    line_buf.extend_from_slice(part);
                                } else {
                                    line_buf.clear();
                                    skip_line = true;
                                }
                            }
                            break;
                        }
                    }
                    if stop_early || Instant::now() >= deadline {
                        break;
                    }
                }
            }
            if polls[1].revents != 0 {
                loop {
                    let n = unsafe {
                        libc::read(err_fd, read_buf.as_mut_ptr().cast(), read_buf.len())
                    };
                    if n == 0 {
                        err_open = false;
                        break;
                    }
                    if n < 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        if err.kind() == io::ErrorKind::WouldBlock {
                            break;
                        }
                        err_open = false;
                        break;
                    }
                    let chunk = &read_buf[..n as usize];
                    if err_buf.len() < MAX_STDERR_BYTES {
                        let keep = (MAX_STDERR_BYTES - err_buf.len()).min(chunk.len());
                        err_buf.extend_from_slice(&chunk[..keep]);
                    }
                }
            }
        }
    }

    if !stop_early && !timed_out && !skip_line && !line_buf.is_empty() {
        if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&line_buf) {
            let _ = on_line(&map);
        }
    }

    let exit_code = if let Some(status) = exited {
        if out_open || err_open {
            unsafe { libc::kill(-pgid, libc::SIGKILL) };
        }
        status.code().unwrap_or(-1)
    } else {
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
        let _ = child.kill();
        child.wait().ok().and_then(|s| s.code()).unwrap_or(-1)
    };

    let stderr_str = String::from_utf8_lossy(&err_buf).into_owned();
    let partial = stderr_str
        .to_ascii_lowercase()
        .contains("not seeing messages from other users");
    Ok(StreamResult {
        partial,
        timed_out,
        stderr: stderr_str,
        exit_code,
    })
}

/// Fast single-command run using `Read` timeout semantics for short journalctl queries.
fn run_short(args: &[String]) -> Result<(i32, String, String), Failure> {
    let program = tool("journalctl");
    let out = Command::new(&program)
        .args(args)
        .current_dir("/")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| failed(format!("`journalctl` could not be started: {e}")))?;
    Ok((
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    ))
}

#[derive(Debug, Clone)]
struct BootInfo {
    index: i64,
    boot_id: String,
    first_at: u64,
    last_at: u64,
}

fn list_boots() -> Result<Vec<BootInfo>, Failure> {
    let (code, stdout, stderr) = run_short(&[
        "--list-boots".to_string(),
        "--output=json".to_string(),
        "--no-pager".to_string(),
    ])?;
    if code != 0 {
        if stderr.contains("No journal files were found") {
            return Ok(Vec::new());
        }
        return Err(failed(format!(
            "`journalctl --list-boots` failed: {}",
            stderr.trim()
        )));
    }
    let arr: Vec<Value> = serde_json::from_str(stdout.trim()).unwrap_or_default();
    Ok(arr
        .into_iter()
        .filter_map(|item| {
            Some(BootInfo {
                index: item.get("index")?.as_i64()?,
                boot_id: item.get("boot_id")?.as_str()?.to_string(),
                first_at: item.get("first_entry")?.as_u64()? / 1_000_000,
                last_at: item.get("last_entry")?.as_u64()? / 1_000_000,
            })
        })
        .collect())
}

fn journal_bounds() -> (Option<u64>, Option<u64>, bool) {
    let get_one = |lines_arg: &str| -> (Option<u64>, bool) {
        let Ok((code, stdout, stderr)) = run_short(&[
            "--output=json".to_string(),
            "--output-fields=PRIORITY".to_string(),
            "--no-pager".to_string(),
            lines_arg.to_string(),
        ]) else {
            return (None, false);
        };
        let partial = stderr
            .to_ascii_lowercase()
            .contains("not seeing messages from other users");
        if code != 0 {
            return (None, partial);
        }
        let ts = stdout.lines().find_map(|line| {
            let v: Value = serde_json::from_str(line).ok()?;
            v.get("__REALTIME_TIMESTAMP")?.as_str()?.parse::<u64>().ok()
        });
        (ts.map(|m| m / 1_000_000), partial)
    };
    let (oldest, p1) = get_one("--lines=+1");
    let (newest, p2) = get_one("--lines=1");
    (oldest, newest, p1 || p2)
}

fn disk_usage_bytes() -> Option<(u64, String)> {
    let (code, stdout, _) = run_short(&["--disk-usage".to_string(), "--no-pager".to_string()])
        .ok()?;
    if code != 0 {
        return None;
    }
    let line = stdout.trim().to_string();
    // "Archived and active journals take up 506.9M in the file system."
    let token = line
        .split("take up ")
        .nth(1)?
        .split_whitespace()
        .next()?;
    let bytes = parse_human_bytes(token)?;
    Some((bytes, line))
}

fn parse_human_bytes(token: &str) -> Option<u64> {
    let s = token.trim();
    let idx = s
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(s.len());
    let num: f64 = s[..idx].parse().ok()?;
    let mult: f64 = match s[idx..].trim().to_ascii_uppercase().as_str() {
        "" | "B" => 1.0,
        "K" | "KB" | "KIB" => 1024.0,
        "M" | "MB" | "MIB" => 1024.0 * 1024.0,
        "G" | "GB" | "GIB" => 1024.0 * 1024.0 * 1024.0,
        "T" | "TB" | "TIB" => 1024.0_f64.powi(4),
        _ => return None,
    };
    Some((num * mult) as u64)
}

/// Read effective journald.conf settings in systemd precedence order.
#[derive(Debug, Clone, Default)]
pub(crate) struct JournaldSettings {
    pub system_max_use: Option<String>,
    pub system_max_use_bytes: Option<u64>,
    pub system_keep_free: Option<String>,
    pub max_retention_sec: Option<String>,
    pub rate_limit_interval_sec: Option<String>,
    pub rate_limit_burst: Option<String>,
    pub recmcp_override: Option<String>,
}

fn read_journald_settings() -> JournaldSettings {
    let mut cfg = JournaldSettings::default();
    let mut paths: Vec<PathBuf> = Vec::new();
    let push_dropins = |dir: &str, out: &mut Vec<PathBuf>| {
        if let Ok(entries) = fs::read_dir(dir) {
            let mut files: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|ext| ext == "conf"))
                .collect();
            files.sort();
            out.extend(files);
        }
    };
    // Match systemd drop-in precedence: /usr/lib, /run, /etc/journald.conf, /etc/journald.conf.d
    push_dropins("/usr/lib/systemd/journald.conf.d", &mut paths);
    push_dropins("/run/systemd/journald.conf.d", &mut paths);
    paths.push(PathBuf::from("/etc/systemd/journald.conf"));
    push_dropins(JOURNALD_DROPIN_DIR, &mut paths);

    for path in paths {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let mut in_journal = false;
        for line in text.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
                continue;
            }
            if t.starts_with('[') && t.ends_with(']') {
                in_journal = t == "[Journal]";
                continue;
            }
            if !in_journal {
                continue;
            }
            let Some((k, v)) = t.split_once('=') else {
                continue;
            };
            let val = v.trim().to_string();
            if val.is_empty() {
                continue;
            }
            match k.trim() {
                "SystemMaxUse" => {
                    cfg.system_max_use_bytes = parse_journald_bytes(&val);
                    cfg.system_max_use = Some(val);
                }
                "SystemKeepFree" => cfg.system_keep_free = Some(val),
                "MaxRetentionSec" => cfg.max_retention_sec = Some(val),
                "RateLimitIntervalSec" => cfg.rate_limit_interval_sec = Some(val),
                "RateLimitBurst" => cfg.rate_limit_burst = Some(val),
                _ => {}
            }
        }
    }
    if Path::new(JOURNALD_DROPIN).exists() {
        cfg.recmcp_override = Some(JOURNALD_DROPIN.to_string());
    }
    cfg
}

/// Find active per-service log limits written by recmcp.
fn active_unit_limits() -> Vec<(String, String)> {
    let mut found = Vec::new();
    let Ok(entries) = fs::read_dir(SYSTEM_UNITS_DIR) else {
        return found;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(unit) = name.strip_suffix(".d") else {
            continue;
        };
        let file = entry.path().join(UNIT_DROPIN_FILE);
        if let Ok(text) = fs::read_to_string(&file) {
            let burst = text
                .lines()
                .find_map(|l| l.trim().strip_prefix("LogRateLimitBurst="))
                .unwrap_or("?");
            found.push((unit.to_string(), burst.to_string()));
        }
    }
    found.sort();
    found
}

/// Free-space burst multiplier per `man journald.conf` (log2-based table).
pub(crate) fn burst_multiplier(path: &Path) -> Option<(u64, u64)> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let cpath = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(cpath.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let avail = stat.f_bavail.saturating_mul(stat.f_frsize);
    let mib = 1024 * 1024u64;
    let gib = 1024 * mib;
    let mult = if avail <= mib {
        1
    } else if avail <= 16 * mib {
        2
    } else if avail <= 256 * mib {
        3
    } else if avail <= 4 * gib {
        4
    } else if avail <= 64 * gib {
        5
    } else if avail <= 1024 * gib {
        6
    } else {
        7
    };
    Some((avail, mult))
}

fn push_common_filters(
    args: &mut Vec<String>,
    unit: Option<&str>,
    priority: Option<u16>,
    text: Option<&str>,
) {
    if let Some(u) = unit {
        args.push(format!("--unit={u}"));
    }
    if let Some(p) = priority {
        args.push(format!("--priority={p}"));
    }
    if let Some(t) = text {
        args.push(format!("--grep={}", literal_regex(t)));
    }
}

fn push_time_filter(args: &mut Vec<String>, time: &TimeSpec) {
    match time {
        TimeSpec::Boot => args.push("--boot".to_string()),
        TimeSpec::BootOffset(n) => args.push(format!("--boot=-{n}")),
        TimeSpec::Since(s) => args.push(format!("--since={s}")),
    }
}

// ------------------------------------------------------------ summary accumulator

#[derive(Debug, Clone)]
pub(crate) struct KindStat {
    pub id: String,
    pub sender: String,
    pub priority: u8,
    pub count: u64,
    pub first_at: u64,
    pub last_at: u64,
    pub recent_count: u64,
    pub sample: String,
}

struct KindTable {
    kinds: HashMap<String, KindStat>,
    other_lines: u64,
    other_kinds_seen: bool,
    total_lines: u64,
    oldest_seen: Option<u64>,
    newest_seen: Option<u64>,
    now: u64,
}

impl KindTable {
    fn new(now: u64) -> Self {
        Self {
            kinds: HashMap::new(),
            other_lines: 0,
            other_kinds_seen: false,
            total_lines: 0,
            oldest_seen: None,
            newest_seen: None,
            now,
        }
    }

    fn record(
        &mut self,
        at: u64,
        priority: u8,
        sender: String,
        message_id: &str,
        message: &str,
    ) {
        self.total_lines += 1;
        self.oldest_seen = Some(self.oldest_seen.map_or(at, |o| o.min(at)));
        self.newest_seen = Some(self.newest_seen.map_or(at, |n| n.max(at)));
        let id = kind_id(&sender, priority, message_id, message);
        let is_recent = self.now.saturating_sub(at) <= RECENT_SECS;
        if let Some(stat) = self.kinds.get_mut(&id) {
            stat.count += 1;
            stat.first_at = stat.first_at.min(at);
            if at >= stat.last_at {
                stat.last_at = at;
                // Keep the newest real line, never a masked template.
                if !message.is_empty() && stat.sample.is_empty() {
                    stat.sample = truncate_utf8(message.to_string(), SAMPLE_BYTES);
                }
            }
            if is_recent {
                stat.recent_count += 1;
            }
            return;
        }
        if self.kinds.len() >= MAX_KINDS {
            self.other_lines += 1;
            self.other_kinds_seen = true;
            return;
        }
        self.kinds.insert(
            id.clone(),
            KindStat {
                id,
                sender,
                priority,
                count: 1,
                first_at: at,
                last_at: at,
                recent_count: u64::from(is_recent),
                sample: truncate_utf8(message.to_string(), SAMPLE_BYTES),
            },
        );
    }

    fn sorted_kinds(&self) -> Vec<KindStat> {
        let mut v: Vec<KindStat> = self.kinds.values().cloned().collect();
        v.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| b.count.cmp(&a.count))
                .then_with(|| b.last_at.cmp(&a.last_at))
        });
        v
    }
}

fn entry_ts_secs(entry: &Map<String, Value>) -> u64 {
    entry
        .get("__REALTIME_TIMESTAMP")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0)
        / 1_000_000
}

fn entry_priority(entry: &Map<String, Value>) -> u8 {
    entry
        .get("PRIORITY")
        .and_then(Value::as_str)
        .and_then(|s| s.parse::<u8>().ok())
        .unwrap_or(6)
        .min(7)
}

// ------------------------------------------------------------ reading: summary

pub(crate) struct SummaryResult {
    pub total_lines: u64,
    pub span_label: String,
    pub importance: u16,
    pub kinds: Vec<KindStat>,
    pub other_lines: u64,
    pub other_kinds_overflow: bool,
    pub partial: bool,
    pub incomplete: bool,
    pub counted_from: Option<u64>,
    pub oldest_kept: Option<u64>,
    pub usage_bytes: Option<u64>,
    pub max_use_bytes: Option<u64>,
    pub verified: bool,
}

pub(crate) fn summary(
    unit: Option<&str>,
    time: Option<&str>,
    importance: Option<u16>,
    text: Option<&str>,
) -> Result<SummaryResult, Failure> {
    let unit_checked = unit.map(valid_filter_unit).transpose()?;
    let unit = unit_checked.as_deref();
    let time_raw = time.unwrap_or("boot");
    let spec = valid_time_spec(time_raw)?;
    let prio = importance.unwrap_or(4);
    let now = unix_secs();
    let deadline = Instant::now() + STREAM_LIMIT;

    if host::init() == Init::Openrc {
        if matches!(spec, TimeSpec::BootOffset(_)) {
            return Err(bad_request(
                "AcornOS keeps no list of earlier starts. Use `time` `boot`, `-1h`, `yesterday` or a date and time.",
            ));
        }
        return summary_openrc(unit, time_raw, prio, text, now, deadline);
    }

    // Count total lines in the selected time window (fast without MESSAGE) or
    // stream directly with priority filter for quick urgent summaries.
    let mut table = KindTable::new(now);
    let mut args = vec![
        "--output=json".to_string(),
        "--output-fields=PRIORITY,MESSAGE_ID,_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_COMM,_TRANSPORT,SYSLOG_IDENTIFIER,MESSAGE".to_string(),
        "--no-pager".to_string(),
        "--all".to_string(),
        "--reverse".to_string(),
    ];
    push_time_filter(&mut args, &spec);
    push_common_filters(&mut args, unit, Some(prio), text);

    let res = stream_journal(&args, deadline, |entry| {
        let at = entry_ts_secs(entry);
        let p = entry_priority(entry);
        let (sender, _) = sender_of(entry);
        let mid = decode_field(entry.get("MESSAGE_ID"));
        let msg = decode_field(entry.get("MESSAGE"));
        table.record(at, p, sender, &mid, &msg);
        true
    })?;

    if res.exit_code != 0 && !res.timed_out && table.total_lines == 0 {
        // journalctl returns 1 with empty stderr when --grep matches nothing.
        if !(res.exit_code == 1 && res.stderr.trim().is_empty()) {
            if res.stderr.contains("No journal files were found") {
                return Err(failed("No journal files were found on this system."));
            }
            return Err(failed(format!("journalctl failed: {}", res.stderr.trim())));
        }
    }

    let (oldest_kept, _, p_bounds) = journal_bounds();
    let usage = disk_usage_bytes();
    let cfg = read_journald_settings();
    let span_label = match &spec {
        TimeSpec::Boot => "this start-up".to_string(),
        TimeSpec::BootOffset(1) => "the previous start-up".to_string(),
        TimeSpec::BootOffset(n) => format!("start-up -{n}"),
        TimeSpec::Since(s) => format!("since {s}"),
    };
    let counted_from = res.timed_out.then_some(table.oldest_seen).flatten();

    Ok(SummaryResult {
        total_lines: table.total_lines,
        span_label,
        importance: prio,
        kinds: table.sorted_kinds(),
        other_lines: table.other_lines,
        other_kinds_overflow: table.other_kinds_seen,
        partial: res.partial || p_bounds,
        incomplete: res.timed_out,
        counted_from,
        oldest_kept,
        usage_bytes: usage.map(|(b, _)| b),
        max_use_bytes: cfg.system_max_use_bytes,
        verified: true,
    })
}

fn summary_openrc(
    unit: Option<&str>,
    time_raw: &str,
    prio: u16,
    text: Option<&str>,
    now: u64,
    deadline: Instant,
) -> Result<SummaryResult, Failure> {
    let since = syslog::parse_moment(time_raw)?;
    let mut table = KindTable::new(now);
    let scan = syslog::scan(since, None, unit, Some(prio), text, deadline, |at, p, tag, msg, _| {
        let sender = tag.unwrap_or("-").to_string();
        table.record(at, p, sender, "", msg);
        true
    })?;
    let (usage_bytes, _) = syslog::file_sizes();
    Ok(SummaryResult {
        total_lines: table.total_lines,
        span_label: if time_raw == "boot" {
            "this start-up".to_string()
        } else {
            format!("since {time_raw}")
        },
        importance: prio,
        kinds: table.sorted_kinds(),
        other_lines: table.other_lines,
        other_kinds_overflow: table.other_kinds_seen,
        partial: scan.timed_out,
        incomplete: scan.timed_out,
        counted_from: scan.only_since,
        oldest_kept: scan.oldest_at,
        usage_bytes: Some(usage_bytes),
        max_use_bytes: None,
        verified: false,
    })
}

// ------------------------------------------------------------ reading: new

pub(crate) struct CompareItem {
    pub stat: KindStat,
    pub before_count: u64,
    pub rate_ratio: f64,
}

pub(crate) struct CompareResult {
    pub comparable: bool,
    pub reason: Option<String>,
    pub label: String,
    pub importance: u16,
    pub new_kinds: Vec<KindStat>,
    pub spiked_kinds: Vec<CompareItem>,
    pub stopped_serious: Vec<KindStat>,
    pub partial: bool,
    pub incomplete: bool,
    pub oldest_kept: Option<u64>,
    pub verified: bool,
}

fn find_run_started(id: &str) -> Option<u64> {
    if !run::valid_run_id(id) {
        return None;
    }
    let person = run::person_runs_dir().join(id);
    if let Some(rec) = run::read_record(&person) {
        return Some(rec.started);
    }
    let root = Path::new(run::ROOT_RUNS).join(id);
    run::read_record(&root).map(|rec| rec.started)
}

pub(crate) fn compare_new(
    than: Option<&str>,
    unit: Option<&str>,
    importance: Option<u16>,
    text: Option<&str>,
) -> Result<CompareResult, Failure> {
    let unit_checked = unit.map(valid_filter_unit).transpose()?;
    let unit = unit_checked.as_deref();
    let than_raw = than.unwrap_or("previous").trim();
    let prio = importance.unwrap_or(4);
    let now = unix_secs();

    if host::init() == Init::Openrc {
        if than_raw == "previous" || than_raw.starts_with("start:-") {
            return Ok(CompareResult {
                comparable: false,
                reason: Some(
                    "AcornOS keeps no list of earlier starts, so this log cannot compare with the start before. Pass `than` with a time (such as `-1h` or `2026-12-29 10:00`) or a run id."
                        .to_string(),
                ),
                label: than_raw.to_string(),
                importance: prio,
                new_kinds: Vec::new(),
                spiked_kinds: Vec::new(),
                stopped_serious: Vec::new(),
                partial: false,
                incomplete: false,
                oldest_kept: syslog::oldest_timestamp(),
                verified: false,
            });
        }
        let split_at = if let Some(started) = find_run_started(than_raw) {
            started
        } else if run::valid_run_id(than_raw) {
            return Err(bad_request(format!(
                "No run `{}` was found in the run history.",
                shown(than_raw)
            )));
        } else {
            syslog::parse_moment(than_raw)?
        };
        let label = if run::valid_run_id(than_raw) {
            format!("run {than_raw}")
        } else {
            than_raw.to_string()
        };
        return compare_openrc(split_at, label, unit, prio, text, now);
    }

    let (oldest_kept, _, p_bounds) = journal_bounds();
    let is_boot_cmp = than_raw == "previous" || than_raw.starts_with("start:-");
    if is_boot_cmp {
        let offset: i64 = if than_raw == "previous" {
            -1
        } else {
            let spec = valid_time_spec(than_raw)?;
            match spec {
                TimeSpec::BootOffset(n) => -(n as i64),
                _ => -1,
            }
        };
        let boots = list_boots()?;
        let cur_boot = boots.iter().find(|b| b.index == 0);
        let prev_boot = boots.iter().find(|b| b.index == offset);
        let (Some(cur), Some(prev)) = (cur_boot, prev_boot) else {
            return Ok(CompareResult {
                comparable: false,
                reason: Some(format!(
                    "The log does not reach back to `{than_raw}` (only {} start-up{} kept{}). Cannot say whether anything is new.",
                    boots.len(),
                    if boots.len() == 1 { " is" } else { "s are" },
                    oldest_kept
                        .map(|t| format!(", oldest entry {}", fmt_utc_or_local(t)))
                        .unwrap_or_default()
                )),
                label: than_raw.to_string(),
                importance: prio,
                new_kinds: Vec::new(),
                spiked_kinds: Vec::new(),
                stopped_serious: Vec::new(),
                partial: p_bounds,
                incomplete: false,
                oldest_kept,
                verified: true,
            });
        };
        // Stream both boots.
        let (after_tbl, r_after) =
            stream_kind_table(&["--boot=0".to_string()], unit, prio, text, now, COMPARE_SIDE_LIMIT)?;
        let (before_tbl, r_before) = stream_kind_table(
            &[format!("--boot={}", prev.boot_id)],
            unit,
            prio,
            text,
            now,
            COMPARE_SIDE_LIMIT,
        )?;
        let after_secs = now.saturating_sub(cur.first_at).max(60) as f64;
        let before_secs = prev.last_at.saturating_sub(prev.first_at).max(60) as f64;
        return Ok(diff_tables(
            &after_tbl,
            &before_tbl,
            after_secs,
            before_secs,
            if offset == -1 {
                "the previous start-up".to_string()
            } else {
                format!("start-up {offset}")
            },
            prio,
            r_after.partial || r_before.partial || p_bounds,
            r_after.timed_out || r_before.timed_out,
            oldest_kept,
            true,
        ));
    }

    // Time or run ID comparison.
    let (split_at, label) = if let Some(started) = find_run_started(than_raw) {
        (started, format!("run {than_raw}"))
    } else if run::valid_run_id(than_raw) {
        return Err(bad_request(format!(
            "No run `{}` was found in the run history.",
            shown(than_raw)
        )));
    } else {
        let _ = valid_time_spec(than_raw)?;
        let ts = syslog::parse_moment(than_raw)?;
        (ts, than_raw.to_string())
    };
    if split_at >= now {
        return Ok(CompareResult {
            comparable: false,
            reason: Some(format!(
                "`{label}` is in the future or at the current moment, so there is no period after it to compare."
            )),
            label,
            importance: prio,
            new_kinds: Vec::new(),
            spiked_kinds: Vec::new(),
            stopped_serious: Vec::new(),
            partial: p_bounds,
            incomplete: false,
            oldest_kept,
            verified: true,
        });
    }
    let after_span = now.saturating_sub(split_at).max(60);
    let before_start = split_at.saturating_sub(after_span);
    match oldest_kept {
        None => {
            return Ok(CompareResult {
                comparable: false,
                reason: Some("The log is empty or unreadable, so nothing can be compared.".to_string()),
                label,
                importance: prio,
                new_kinds: Vec::new(),
                spiked_kinds: Vec::new(),
                stopped_serious: Vec::new(),
                partial: p_bounds,
                incomplete: false,
                oldest_kept,
                verified: true,
            });
        }
        Some(oldest) if oldest >= split_at => {
            return Ok(CompareResult {
                comparable: false,
                reason: Some(format!(
                    "The log only goes back to {}, which is after `{label}`. Cannot compare or say nothing is new.",
                    fmt_utc_or_local(oldest)
                )),
                label,
                importance: prio,
                new_kinds: Vec::new(),
                spiked_kinds: Vec::new(),
                stopped_serious: Vec::new(),
                partial: p_bounds,
                incomplete: false,
                oldest_kept,
                verified: true,
            });
        }
        Some(oldest) if oldest > before_start => {
            return Ok(CompareResult {
                comparable: false,
                reason: Some(format!(
                    "The log only goes back to {}, so it does not cover the comparison window before `{label}` (needs {}). Cannot say whether messages are new.",
                    fmt_utc_or_local(oldest),
                    fmt_utc_or_local(before_start)
                )),
                label,
                importance: prio,
                new_kinds: Vec::new(),
                spiked_kinds: Vec::new(),
                stopped_serious: Vec::new(),
                partial: p_bounds,
                incomplete: false,
                oldest_kept,
                verified: true,
            });
        }
        Some(_) => {}
    }

    let (after_tbl, r_after) = stream_kind_table(
        &[format!("--since=@{split_at}")],
        unit,
        prio,
        text,
        now,
        COMPARE_SIDE_LIMIT,
    )?;
    let (before_tbl, r_before) = stream_kind_table(
        &[
            format!("--since=@{before_start}"),
            format!("--until=@{}", split_at.saturating_sub(1)),
        ],
        unit,
        prio,
        text,
        now,
        COMPARE_SIDE_LIMIT,
    )?;
    let actual_after = after_span as f64;
    let actual_before = split_at.saturating_sub(before_start).max(60) as f64;
    Ok(diff_tables(
        &after_tbl,
        &before_tbl,
        actual_after,
        actual_before,
        label,
        prio,
        r_after.partial || r_before.partial || p_bounds,
        r_after.timed_out || r_before.timed_out,
        oldest_kept,
        true,
    ))
}

fn compare_openrc(
    split_at: u64,
    label: String,
    unit: Option<&str>,
    prio: u16,
    text: Option<&str>,
    now: u64,
) -> Result<CompareResult, Failure> {
    let oldest = syslog::oldest_timestamp();
    let after_span = now.saturating_sub(split_at).max(60);
    let before_start = split_at.saturating_sub(after_span);
    if let Some(o) = oldest {
        if o > before_start {
            return Ok(CompareResult {
                comparable: false,
                reason: Some(format!(
                    "The log only goes back to {}, which does not cover the window before `{label}` (needs {}). Cannot say whether messages are new.",
                    fmt_utc_or_local(o),
                    fmt_utc_or_local(before_start)
                )),
                label,
                importance: prio,
                new_kinds: Vec::new(),
                spiked_kinds: Vec::new(),
                stopped_serious: Vec::new(),
                partial: false,
                incomplete: false,
                oldest_kept: oldest,
                verified: false,
            });
        }
    } else {
        return Ok(CompareResult {
            comparable: false,
            reason: Some("The log could not be read or is empty.".to_string()),
            label,
            importance: prio,
            new_kinds: Vec::new(),
            spiked_kinds: Vec::new(),
            stopped_serious: Vec::new(),
            partial: false,
            incomplete: false,
            oldest_kept: None,
            verified: false,
        });
    }
    let mut after_tbl = KindTable::new(now);
    let mut before_tbl = KindTable::new(now);
    let d1 = Instant::now() + COMPARE_SIDE_LIMIT;
    let s1 = syslog::scan(split_at, None, unit, Some(prio), text, d1, |at, p, tag, msg, _| {
        after_tbl.record(at, p, tag.unwrap_or("-").to_string(), "", msg);
        true
    })?;
    let d2 = Instant::now() + COMPARE_SIDE_LIMIT;
    let s2 = syslog::scan(
        before_start,
        Some(split_at.saturating_sub(1)),
        unit,
        Some(prio),
        text,
        d2,
        |at, p, tag, msg, _| {
            before_tbl.record(at, p, tag.unwrap_or("-").to_string(), "", msg);
            true
        },
    )?;
    Ok(diff_tables(
        &after_tbl,
        &before_tbl,
        after_span as f64,
        after_span as f64,
        label,
        prio,
        false,
        s1.timed_out || s2.timed_out,
        oldest,
        false,
    ))
}

fn stream_kind_table(
    extra: &[String],
    unit: Option<&str>,
    prio: u16,
    text: Option<&str>,
    now: u64,
    limit: Duration,
) -> Result<(KindTable, StreamResult), Failure> {
    let mut table = KindTable::new(now);
    let mut args = vec![
        "--output=json".to_string(),
        "--output-fields=PRIORITY,MESSAGE_ID,_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_COMM,_TRANSPORT,SYSLOG_IDENTIFIER,MESSAGE".to_string(),
        "--no-pager".to_string(),
        "--all".to_string(),
        "--reverse".to_string(),
    ];
    args.extend(extra.iter().cloned());
    push_common_filters(&mut args, unit, Some(prio), text);
    let res = stream_journal(&args, Instant::now() + limit, |entry| {
        let at = entry_ts_secs(entry);
        let p = entry_priority(entry);
        let (sender, _) = sender_of(entry);
        let mid = decode_field(entry.get("MESSAGE_ID"));
        let msg = decode_field(entry.get("MESSAGE"));
        table.record(at, p, sender, &mid, &msg);
        true
    })?;
    Ok((table, res))
}

#[allow(clippy::too_many_arguments)]
fn diff_tables(
    after: &KindTable,
    before: &KindTable,
    after_secs: f64,
    before_secs: f64,
    label: String,
    importance: u16,
    partial: bool,
    incomplete: bool,
    oldest_kept: Option<u64>,
    verified: bool,
) -> CompareResult {
    let mut new_kinds = Vec::new();
    let mut spiked_kinds = Vec::new();
    let mut stopped_serious = Vec::new();

    for (id, stat) in &after.kinds {
        match before.kinds.get(id) {
            None => new_kinds.push(stat.clone()),
            Some(prev) => {
                let after_rate = (stat.count as f64) / after_secs.max(60.0);
                let before_rate = (prev.count as f64) / before_secs.max(60.0);
                if stat.count >= 5 && before_rate > 0.0 && after_rate >= 10.0 * before_rate {
                    spiked_kinds.push(CompareItem {
                        stat: stat.clone(),
                        before_count: prev.count,
                        rate_ratio: after_rate / before_rate,
                    });
                }
            }
        }
    }
    for (id, stat) in &before.kinds {
        if !after.kinds.contains_key(id) && stat.priority <= 3 {
            stopped_serious.push(stat.clone());
        }
    }
    new_kinds.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| b.count.cmp(&a.count)));
    spiked_kinds.sort_by(|a, b| {
        a.stat
            .priority
            .cmp(&b.stat.priority)
            .then_with(|| b.rate_ratio.total_cmp(&a.rate_ratio))
    });
    stopped_serious
        .sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| b.count.cmp(&a.count)));

    CompareResult {
        comparable: true,
        reason: None,
        label,
        importance,
        new_kinds,
        spiked_kinds,
        stopped_serious,
        partial,
        incomplete,
        oldest_kept,
        verified,
    }
}

// -------------------------------------------------- reading: lines with kind

#[derive(Debug, Clone)]
pub(crate) struct MatchedLine {
    pub cursor: String,
    pub at: u64,
    pub priority: u8,
    pub sender: String,
    pub text: String,
}

pub(crate) struct KindLinesResult {
    pub lines: Vec<MatchedLine>,
    pub partial: bool,
    pub incomplete: bool,
    pub verified: bool,
}

pub(crate) fn lines_by_kind(
    kind: &str,
    unit: Option<&str>,
    time: Option<&str>,
    importance: Option<u16>,
    text: Option<&str>,
    before: Option<&str>,
    after: Option<&str>,
) -> Result<KindLinesResult, Failure> {
    let unit_checked = unit.map(valid_filter_unit).transpose()?;
    let unit = unit_checked.as_deref();
    if !valid_kind_id(kind) {
        return Err(bad_request(format!(
            "`{}` is not a valid kind id (expected 8 lowercase hex characters).",
            shown(kind)
        )));
    }
    if before.is_some() && after.is_some() {
        return Err(bad_request(
            "Pass `before` or `after`, not both.",
        ));
    }
    let deadline = Instant::now() + STREAM_LIMIT;
    if host::init() == Init::Openrc {
        let since = time.map(syslog::parse_moment).transpose()?.unwrap_or(0);
        let mut lines = VecDeque::new();
        let scan = syslog::scan(since, None, unit, importance, text, deadline, |at, p, tag, msg, cur| {
            let sender = tag.unwrap_or("-").to_string();
            if kind_id(&sender, p, "", msg) == kind {
                lines.push_front(MatchedLine {
                    cursor: cur.to_string(),
                    at,
                    priority: p,
                    sender,
                    text: truncate_utf8(msg.to_string(), SAMPLE_BYTES),
                });
                if lines.len() >= KIND_LINES_LIMIT {
                    return false;
                }
            }
            true
        })?;
        return Ok(KindLinesResult {
            lines: lines.into_iter().collect(),
            partial: scan.timed_out,
            incomplete: scan.timed_out,
            verified: false,
        });
    }

    let mut args = vec![
        "--output=json".to_string(),
        "--output-fields=PRIORITY,MESSAGE_ID,_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_COMM,_TRANSPORT,SYSLOG_IDENTIFIER,MESSAGE".to_string(),
        "--no-pager".to_string(),
        "--all".to_string(),
    ];
    let is_after = after.is_some();
    if let Some(cur) = after {
        let c = valid_cursor(cur)?;
        args.push(format!("--after-cursor={c}"));
    } else if let Some(cur) = before {
        let c = valid_cursor(cur)?;
        args.push(format!("--cursor={c}"));
        args.push("--reverse".to_string());
    } else {
        if let Some(t) = time {
            push_time_filter(&mut args, &valid_time_spec(t)?);
        }
        args.push("--reverse".to_string());
    }
    push_common_filters(&mut args, unit, importance, text);

    let mut lines = Vec::new();
    let skip_cursor = before.map(str::to_string);
    let res = stream_journal(&args, deadline, |entry| {
        let cur = decode_field(entry.get("__CURSOR"));
        if let Some(skip) = &skip_cursor {
            if cur == *skip || short_mark(&cur) == *skip {
                return true;
            }
        }
        let p = entry_priority(entry);
        let (sender, _) = sender_of(entry);
        let mid = decode_field(entry.get("MESSAGE_ID"));
        let msg = decode_field(entry.get("MESSAGE"));
        if kind_id(&sender, p, &mid, &msg) == kind {
            lines.push(MatchedLine {
                cursor: short_mark(&cur),
                at: entry_ts_secs(entry),
                priority: p,
                sender,
                text: truncate_utf8(msg, SAMPLE_BYTES),
            });
            if lines.len() >= KIND_LINES_LIMIT {
                return false;
            }
        }
        true
    })?;
    if !is_after {
        lines.reverse();
    }
    Ok(KindLinesResult {
        lines,
        partial: res.partial,
        incomplete: res.timed_out,
        verified: true,
    })
}

// -------------------------------------------------- reading: single line info

pub(crate) struct LineDetail {
    pub at: u64,
    pub priority: u8,
    pub cursor: String,
    pub kind_id: String,
    pub sender: String,
    pub verified: bool,
    pub unit: Option<String>,
    pub user_unit: Option<String>,
    pub comm: Option<String>,
    pub exe: Option<String>,
    pub pid: Option<String>,
    pub uid: Option<String>,
    pub user: Option<String>,
    pub gid: Option<String>,
    pub boot_id: Option<String>,
    pub message_id: Option<String>,
    pub cmdline: Option<String>,
    pub message: String,
    pub partial: bool,
}

pub(crate) fn line_detail(cursor_raw: &str) -> Result<LineDetail, Failure> {
    let cursor = valid_cursor(cursor_raw)?;
    if host::init() == Init::Openrc {
        let Some(one) = syslog::read_one(&cursor)? else {
            return Err(failed("No log line exists at that mark any more."));
        };
        let sender = one.tag.unwrap_or_else(|| "-".to_string());
        let kid = kind_id(&sender, one.priority, "", &one.text);
        return Ok(LineDetail {
            at: one.at,
            priority: one.priority,
            cursor,
            kind_id: kid,
            sender: sender.clone(),
            verified: false,
            unit: None,
            user_unit: None,
            comm: None,
            exe: None,
            pid: None,
            uid: None,
            user: None,
            gid: None,
            boot_id: None,
            message_id: None,
            cmdline: None,
            message: one.text,
            partial: false,
        });
    }
    let (code, stdout, stderr) = run_short(&[
        "--output=json".to_string(),
        "--no-pager".to_string(),
        "--all".to_string(),
        format!("--cursor={cursor}"),
        "-n".to_string(),
        "1".to_string(),
    ])?;
    let partial = stderr
        .to_ascii_lowercase()
        .contains("not seeing messages from other users");
    if code != 0 {
        return Err(failed(format!(
            "Could not read line at that mark: {}",
            stderr.trim()
        )));
    }
    let entry: Map<String, Value> = stdout
        .lines()
        .find_map(|l| match serde_json::from_str::<Value>(l).ok()? {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .ok_or_else(|| failed("No journal entry exists at that mark any more."))?;
    let opt = |k: &str| {
        let s = decode_field(entry.get(k));
        (!s.is_empty()).then_some(s)
    };
    let (sender, verified) = sender_of(&entry);
    let p = entry_priority(&entry);
    let mid = opt("MESSAGE_ID").unwrap_or_default();
    let msg = decode_field(entry.get("MESSAGE"));
    let uid_str = opt("_UID");
    let user = uid_str
        .as_deref()
        .and_then(|u| u.parse::<u32>().ok())
        .and_then(|uid| user_info(uid).map(|i| i.name));
    let full_cursor = opt("__CURSOR").unwrap_or(cursor);
    Ok(LineDetail {
        at: entry_ts_secs(&entry),
        priority: p,
        cursor: short_mark(&full_cursor),
        kind_id: kind_id(&sender, p, &mid, &msg),
        sender,
        verified,
        unit: opt("_SYSTEMD_UNIT"),
        user_unit: opt("_SYSTEMD_USER_UNIT"),
        comm: opt("_COMM"),
        exe: opt("_EXE"),
        pid: opt("_PID"),
        uid: uid_str,
        user,
        gid: opt("_GID"),
        boot_id: opt("_BOOT_ID"),
        message_id: (!mid.is_empty()).then_some(mid),
        cmdline: opt("_CMDLINE"),
        message: msg,
        partial,
    })
}

// -------------------------------------------------- reading: around

pub(crate) struct AroundResult {
    pub center_at: u64,
    pub seconds: u64,
    pub target_mark: Option<String>,
    pub lines: Vec<MatchedLine>,
    pub partial: bool,
    pub incomplete: bool,
    pub verified: bool,
}

pub(crate) fn around(at_raw: &str, seconds: Option<u64>) -> Result<AroundResult, Failure> {
    let secs = seconds.unwrap_or(30);
    if !(1..=600).contains(&secs) {
        return Err(bad_request("`seconds` must be between 1 and 600."));
    }
    let openrc = host::init() == Init::Openrc;
    let (center, target_mark) = if is_cursor(at_raw, openrc) {
        let d = line_detail(at_raw)?;
        (d.at, Some(d.cursor))
    } else {
        let _ = valid_time_spec(at_raw)?;
        (syslog::parse_moment(at_raw)?, None)
    };
    let from = center.saturating_sub(secs);
    let to = center.saturating_add(secs);
    let half = AROUND_LIMIT / 2;
    let deadline = Instant::now() + STREAM_LIMIT;

    if openrc {
        let mut before_lines = Vec::new();
        let s1 = syslog::scan(from, Some(center), None, Some(6), None, deadline, |at, p, tag, msg, cur| {
            before_lines.push(MatchedLine {
                cursor: cur.to_string(),
                at,
                priority: p,
                sender: tag.unwrap_or("-").to_string(),
                text: truncate_utf8(msg.to_string(), SAMPLE_BYTES),
            });
            before_lines.len() < half
        })?;
        before_lines.reverse();

        let mut after_lines = Vec::new();
        let s2 = syslog::scan(center.saturating_add(1), Some(to), None, Some(6), None, deadline, |at, p, tag, msg, cur| {
            after_lines.push(MatchedLine {
                cursor: cur.to_string(),
                at,
                priority: p,
                sender: tag.unwrap_or("-").to_string(),
                text: truncate_utf8(msg.to_string(), SAMPLE_BYTES),
            });
            true
        })?;
        after_lines.reverse();
        after_lines.truncate(half);

        let mut lines = before_lines;
        lines.extend(after_lines);
        return Ok(AroundResult {
            center_at: center,
            seconds: secs,
            target_mark,
            lines,
            partial: s1.timed_out || s2.timed_out,
            incomplete: s1.timed_out || s2.timed_out,
            verified: false,
        });
    }

    let before_args = vec![
        "--output=json".to_string(),
        "--output-fields=PRIORITY,_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_COMM,_TRANSPORT,SYSLOG_IDENTIFIER,MESSAGE".to_string(),
        "--no-pager".to_string(),
        "--all".to_string(),
        "--priority=6".to_string(),
        "--reverse".to_string(),
        format!("--since=@{from}"),
        format!("--until=@{center}"),
    ];
    let mut before_lines = Vec::new();
    let r1 = stream_journal(&before_args, deadline, |entry| {
        let (sender, _) = sender_of(entry);
        let cur = decode_field(entry.get("__CURSOR"));
        before_lines.push(MatchedLine {
            cursor: short_mark(&cur),
            at: entry_ts_secs(entry),
            priority: entry_priority(entry),
            sender,
            text: truncate_utf8(decode_field(entry.get("MESSAGE")), SAMPLE_BYTES),
        });
        before_lines.len() < half
    })?;
    before_lines.reverse();

    let after_args = vec![
        "--output=json".to_string(),
        "--output-fields=PRIORITY,_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_COMM,_TRANSPORT,SYSLOG_IDENTIFIER,MESSAGE".to_string(),
        "--no-pager".to_string(),
        "--all".to_string(),
        "--priority=6".to_string(),
        format!("--since=@{}", center.saturating_add(1)),
        format!("--until=@{to}"),
    ];
    let mut after_lines = Vec::new();
    let r2 = stream_journal(&after_args, deadline, |entry| {
        let (sender, _) = sender_of(entry);
        let cur = decode_field(entry.get("__CURSOR"));
        after_lines.push(MatchedLine {
            cursor: short_mark(&cur),
            at: entry_ts_secs(entry),
            priority: entry_priority(entry),
            sender,
            text: truncate_utf8(decode_field(entry.get("MESSAGE")), SAMPLE_BYTES),
        });
        after_lines.len() < half
    })?;

    let mut lines = before_lines;
    lines.extend(after_lines);
    Ok(AroundResult {
        center_at: center,
        seconds: secs,
        target_mark,
        lines,
        partial: r1.partial || r2.partial,
        incomplete: r1.timed_out || r2.timed_out,
        verified: true,
    })
}

// -------------------------------------------------- reading: kept

pub(crate) struct KeptResult {
    pub oldest_kept: Option<u64>,
    pub newest_kept: Option<u64>,
    pub usage_bytes: Option<u64>,
    pub max_use_bytes: Option<u64>,
    pub boots_kept: usize,
    pub settings: JournaldSettings,
    pub unit_limits: Vec<(String, String)>,
    pub multiplier_info: Option<(u64, u64)>,
    pub days: Vec<(String, u64)>,
    pub top_senders: Vec<(String, u64)>,
    pub other_senders_lines: u64,
    pub partial: bool,
    pub incomplete: bool,
    pub counted_from: Option<u64>,
    pub verified: bool,
}

pub(crate) fn kept() -> Result<KeptResult, Failure> {
    let deadline = Instant::now() + STREAM_LIMIT;
    if host::init() == Init::Openrc {
        let (usage_bytes, _) = syslog::file_sizes();
        let mut days: BTreeMap<String, u64> = BTreeMap::new();
        let mut senders: HashMap<String, u64> = HashMap::new();
        let mut other = 0u64;
        let scan = syslog::scan(0, None, None, None, None, deadline, |at, _, tag, _, _| {
            *days.entry(day_string(at)).or_insert(0) += 1;
            let s = tag.unwrap_or("-").to_string();
            if let Some(c) = senders.get_mut(&s) {
                *c += 1;
            } else if senders.len() < MAX_SENDERS {
                senders.insert(s, 1);
            } else {
                other += 1;
            }
            true
        })?;
        let mut top: Vec<(String, u64)> = senders.into_iter().collect();
        top.sort_by_key(|a| std::cmp::Reverse(a.1));
        top.truncate(10);
        let day_vec: Vec<(String, u64)> = days.into_iter().rev().collect();
        return Ok(KeptResult {
            oldest_kept: scan.oldest_at,
            newest_kept: scan.newest_at,
            usage_bytes: Some(usage_bytes),
            max_use_bytes: None,
            boots_kept: 0,
            settings: JournaldSettings::default(),
            unit_limits: Vec::new(),
            multiplier_info: None,
            days: day_vec,
            top_senders: top,
            other_senders_lines: other,
            partial: scan.timed_out,
            incomplete: scan.timed_out,
            counted_from: scan.only_since,
            verified: false,
        });
    }

    let (oldest_kept, newest_kept, p_bounds) = journal_bounds();
    let usage = disk_usage_bytes();
    let boots_kept = list_boots().map(|b| b.len()).unwrap_or(0);
    let settings = read_journald_settings();
    let unit_limits = active_unit_limits();
    let multiplier_info = burst_multiplier(Path::new("/var/log/journal"))
        .or_else(|| burst_multiplier(Path::new("/var/log")));

    // Omit MESSAGE for fast counting across 1M+ lines.
    let args = vec![
        "--output=json".to_string(),
        "--output-fields=_SYSTEMD_UNIT,_SYSTEMD_USER_UNIT,_COMM,_TRANSPORT,SYSLOG_IDENTIFIER".to_string(),
        "--no-pager".to_string(),
        "--reverse".to_string(),
    ];
    let mut days: BTreeMap<String, u64> = BTreeMap::new();
    let mut senders: HashMap<String, u64> = HashMap::new();
    let mut other = 0u64;
    let mut oldest_seen: Option<u64> = None;
    let res = stream_journal(&args, deadline, |entry| {
        let at = entry_ts_secs(entry);
        oldest_seen = Some(oldest_seen.map_or(at, |o| o.min(at)));
        *days.entry(day_string(at)).or_insert(0) += 1;
        let (s, _) = sender_of(entry);
        if let Some(c) = senders.get_mut(&s) {
            *c += 1;
        } else if senders.len() < MAX_SENDERS {
            senders.insert(s, 1);
        } else {
            other += 1;
        }
        true
    })?;
    let mut top: Vec<(String, u64)> = senders.into_iter().collect();
    top.sort_by_key(|a| std::cmp::Reverse(a.1));
    top.truncate(10);
    let day_vec: Vec<(String, u64)> = days.into_iter().rev().collect();
    Ok(KeptResult {
        oldest_kept,
        newest_kept,
        usage_bytes: usage.map(|(b, _)| b),
        max_use_bytes: settings.system_max_use_bytes,
        boots_kept,
        settings,
        unit_limits,
        multiplier_info,
        days: day_vec,
        top_senders: top,
        other_senders_lines: other,
        partial: res.partial || p_bounds,
        incomplete: res.timed_out,
        counted_from: res.timed_out.then_some(oldest_seen).flatten(),
        verified: true,
    })
}

fn day_string(seconds: u64) -> String {
    let mut buf = [0u8; 16];
    let len = unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&(seconds as libc::time_t), &mut parts).is_null() {
            return "unknown".to_string();
        }
        libc::strftime(buf.as_mut_ptr().cast(), buf.len(), c"%F".as_ptr(), &parts)
    };
    String::from_utf8_lossy(&buf[..len]).into_owned()
}

fn fmt_utc_or_local(seconds: u64) -> String {
    let mut buf = [0u8; 32];
    let len = unsafe {
        let mut parts: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&(seconds as libc::time_t), &mut parts).is_null() {
            return format!("second {seconds}");
        }
        libc::strftime(buf.as_mut_ptr().cast(), buf.len(), c"%F %T".as_ptr(), &parts)
    };
    String::from_utf8_lossy(&buf[..len]).into_owned()
}

// -------------------------------------------------- limits & preview & apply

/// Check limits before `logs.change` runs (called from `limits.rs` and `preview`).
pub(crate) fn check_change_limits(args: &Value) -> Result<(), Failure> {
    if host::init() == Init::Openrc {
        return Err(Failure::new(
            FailureKind::Refused,
            "This system uses BusyBox syslogd, which has no journald settings or per-service limits. `logs_change` is not supported here.",
        ));
    }
    let text = |k: &str| args.get(k).and_then(Value::as_str);
    let num = |k: &str| args.get(k).and_then(Value::as_u64);
    let action = text("action").unwrap_or("");
    let size = text("size");
    let days = num("days");
    let service = text("service");
    let lines = num("lines");
    if let Some(why) = text("why") {
        valid_why(why)?;
    } else {
        return Err(bad_request("`why` is required."));
    }
    validate_combination(action, size, days, service, lines)?;
    if let Some(s) = size {
        if s != "default" {
            valid_size(s)?;
        }
    }
    if let Some(d) = days {
        valid_days(d)?;
    }
    if let Some(l) = lines {
        valid_burst(l)?;
    }
    if let Some(svc) = service {
        let unit = valid_limit_unit(svc)?;
        if action == "limit" {
            ensure_unit_exists(&unit)?;
        }
    }
    Ok(())
}

/// Confirm the service unit actually exists in systemd (`LoadState != not-found`).
fn ensure_unit_exists(unit: &str) -> Result<(), Failure> {
    let out = Command::new(tool("systemctl"))
        .args(["show", "--property=LoadState", "--", unit])
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| failed(format!("`systemctl` could not be started: {e}")))?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let load_state = stdout
        .lines()
        .find_map(|l| l.strip_prefix("LoadState="))
        .unwrap_or("not-found");
    if load_state == "not-found" {
        return Err(bad_request(format!(
            "Service `{unit}` was not found by systemd (`LoadState=not-found`)."
        )));
    }
    Ok(())
}

/// Inspect archived journal files under `/var/log/journal` to estimate how many
/// bytes and days would be removed by `vacuum_size` / `vacuum_time`.
fn estimate_vacuum(
    max_bytes: Option<u64>,
    max_days: Option<u64>,
) -> (u64, u64, u64, Option<u64>) {
    // Active files end in `.journal` without `@`; archived files contain `@`.
    let mut files: Vec<(u64, u64, bool)> = Vec::new(); // (mtime, size, archived)
    let mut total_bytes = 0u64;
    if let Ok(machines) = fs::read_dir("/var/log/journal") {
        for m in machines.flatten() {
            let Ok(entries) = fs::read_dir(m.path()) else {
                continue;
            };
            for e in entries.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.ends_with(".journal") && !name.ends_with(".journal~") {
                    continue;
                }
                let Ok(meta) = e.metadata() else {
                    continue;
                };
                let size = meta.len();
                let mtime = u64::try_from(meta.mtime()).unwrap_or(0);
                let archived = name.contains('@') || name.ends_with(".journal~");
                total_bytes = total_bytes.saturating_add(size);
                files.push((mtime, size, archived));
            }
        }
    }
    if files.is_empty() {
        let usage = disk_usage_bytes().map(|(b, _)| b).unwrap_or(0);
        let freed = max_bytes.map_or(0, |cap| usage.saturating_sub(cap));
        let (oldest, _, _) = journal_bounds();
        return (usage, freed, usage.saturating_sub(freed), oldest);
    }
    // Sort oldest first so we simulate journald's vacuum order.
    files.sort_by_key(|f| f.0);
    let now = unix_secs();
    let cutoff = max_days.map(|d| now.saturating_sub(d * 86_400));
    let mut remaining = total_bytes;
    let mut freed = 0u64;
    let mut oldest_after: Option<u64> = None;

    for (mtime, size, archived) in files {
        let over_time = cutoff.is_some_and(|c| mtime < c);
        let over_size = max_bytes.is_some_and(|cap| remaining > cap);
        if archived && (over_time || over_size) {
            remaining = remaining.saturating_sub(size);
            freed = freed.saturating_add(size);
        } else if oldest_after.is_none() {
            oldest_after = Some(mtime);
        }
    }
    (total_bytes, freed, remaining, oldest_after)
}

fn format_keep_dropin(size: Option<&str>, days: Option<u64>, why: &str) -> String {
    let mut out = format!(
        "# Written by recmcp logs_change.\n# Reason: {why}\n[Journal]\n"
    );
    if let Some(s) = size {
        out.push_str(&format!("SystemMaxUse={s}\n"));
    }
    if let Some(d) = days {
        out.push_str(&format!("MaxRetentionSec={d}d\n"));
    }
    out
}

fn format_limit_dropin(lines: u64, why: &str) -> String {
    format!(
        "# Written by recmcp logs_change.\n# Reason: {why}\n[Service]\nLogRateLimitIntervalSec=30s\nLogRateLimitBurst={lines}\n"
    )
}

pub(crate) fn preview_change(
    action: &str,
    size: Option<&str>,
    days: Option<u64>,
    service: Option<&str>,
    lines: Option<u64>,
    why: &str,
) -> Result<Value, Failure> {
    let args = json!({
        "action": action,
        "size": size,
        "days": days,
        "service": service,
        "lines": lines,
        "why": why,
    });
    check_change_limits(&args)?;
    let why = valid_why(why)?;
    let mut answer = Map::new();
    answer.insert("preview".to_string(), json!(true));
    answer.insert("changed".to_string(), json!(false));
    answer.insert("action".to_string(), json!(action));
    answer.insert("why".to_string(), json!(why));

    match action {
        "keep" => {
            if size == Some("default") {
                let exists = Path::new(JOURNALD_DROPIN).exists();
                answer.insert("file".to_string(), json!(JOURNALD_DROPIN));
                answer.insert(
                    "message".to_string(),
                    json!(if exists {
                        format!("Would remove {JOURNALD_DROPIN} and restart systemd-journald.service to restore the system default retention limit.")
                    } else {
                        format!("{JOURNALD_DROPIN} does not exist; nothing would change.")
                    }),
                );
            } else {
                let size_norm = size.map(valid_size).transpose()?;
                let max_bytes = size_norm.as_ref().map(|(_, b)| *b);
                let (total, freed, after, oldest_after) = estimate_vacuum(max_bytes, days);
                let content = format_keep_dropin(
                    size_norm.as_ref().map(|(s, _)| s.as_str()),
                    days,
                    &why,
                );
                answer.insert("file".to_string(), json!(JOURNALD_DROPIN));
                answer.insert("content".to_string(), json!(content));
                answer.insert("current_bytes".to_string(), json!(total));
                answer.insert("estimated_freed_bytes".to_string(), json!(freed));
                answer.insert("estimated_after_bytes".to_string(), json!(after));
                answer.insert("oldest_after".to_string(), json!(oldest_after));
                answer.insert(
                    "message".to_string(),
                    json!(format!(
                        "Would write {JOURNALD_DROPIN} and restart systemd-journald.service. Current size about {} MiB; about {} MiB would be freed, oldest kept around {}.",
                        total / (1024 * 1024),
                        freed / (1024 * 1024),
                        oldest_after.map(fmt_utc_or_local).unwrap_or_else(|| "unknown".to_string())
                    )),
                );
            }
        }
        "limit" => {
            let unit = valid_limit_unit(service.unwrap_or(""))?;
            let burst = valid_burst(lines.unwrap_or(0))?;
            let path = format!("{SYSTEM_UNITS_DIR}/{unit}.d/{UNIT_DROPIN_FILE}");
            let content = format_limit_dropin(burst, &why);
            answer.insert("file".to_string(), json!(path));
            answer.insert("service".to_string(), json!(unit));
            answer.insert("lines".to_string(), json!(burst));
            answer.insert("content".to_string(), json!(content));
            answer.insert(
                "message".to_string(),
                json!(format!(
                    "Would write {path} limiting {unit} to {burst} lines per 30 seconds and run systemctl daemon-reload. Note: a rate limit treats the symptom; repair {unit} itself to stop the flood."
                )),
            );
        }
        "unlimit" => {
            let unit = valid_limit_unit(service.unwrap_or(""))?;
            let path = format!("{SYSTEM_UNITS_DIR}/{unit}.d/{UNIT_DROPIN_FILE}");
            let exists = Path::new(&path).exists();
            answer.insert("file".to_string(), json!(path));
            answer.insert("service".to_string(), json!(unit));
            answer.insert(
                "message".to_string(),
                json!(if exists {
                    format!("Would remove {path} and run systemctl daemon-reload.")
                } else {
                    format!("{path} does not exist; nothing would change.")
                }),
            );
        }
        "clean_up" => {
            let size_norm = size.map(valid_size).transpose()?;
            let max_bytes = size_norm.as_ref().map(|(_, b)| *b);
            let (total, freed, after, oldest_after) = estimate_vacuum(max_bytes, days);
            answer.insert("current_bytes".to_string(), json!(total));
            answer.insert("estimated_freed_bytes".to_string(), json!(freed));
            answer.insert("estimated_after_bytes".to_string(), json!(after));
            answer.insert("oldest_after".to_string(), json!(oldest_after));
            answer.insert(
                "message".to_string(),
                json!(format!(
                    "Would delete archived journal files (active file is always kept). Current size about {} MiB; about {} MiB would be freed, oldest kept around {}.",
                    total / (1024 * 1024),
                    freed / (1024 * 1024),
                    oldest_after.map(fmt_utc_or_local).unwrap_or_else(|| "unknown".to_string())
                )),
            );
        }
        _ => {}
    }
    Ok(Value::Object(answer))
}

/// Hidden subcommand `recmcp logs-change`: runs as root inside root-helper's
/// isolated unit. Re-validates every argument and writes ONLY the two design
/// paths (`/etc/systemd/journald.conf.d/60-recmcp.conf` and
/// `/etc/systemd/system/<UNIT>.d/60-recmcp-log.conf`).
pub fn apply_change(
    action: &str,
    size: Option<&str>,
    days: Option<u64>,
    service: Option<&str>,
    lines: Option<u64>,
    why: &str,
) -> anyhow::Result<()> {
    anyhow::ensure!(euid() == 0, "logs-change runs as root through root-helper");
    if host::init() == Init::Openrc {
        anyhow::bail!("This system uses BusyBox syslogd; logs_change is not supported here.");
    }
    let why = valid_why(why).map_err(|f| anyhow::anyhow!("{}", f.text))?;
    validate_combination(action, size, days, service, lines)
        .map_err(|f| anyhow::anyhow!("{}", f.text))?;

    let result = match action {
        "keep" => apply_keep(size, days, &why)?,
        "limit" => apply_limit(service.unwrap_or(""), lines.unwrap_or(0), &why)?,
        "unlimit" => apply_unlimit(service.unwrap_or(""), &why)?,
        "clean_up" => apply_clean_up(size, days, &why)?,
        other => anyhow::bail!("unknown action `{other}`"),
    };
    println!("{result}");
    Ok(())
}

fn ensure_root_dir(path: &Path) -> anyhow::Result<()> {
    if !path.exists() {
        fs::create_dir(path)?;
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    let canon = root_alone(path).map_err(anyhow::Error::msg)?;
    let meta = fs::symlink_metadata(&canon)?;
    anyhow::ensure!(meta.is_dir() && !meta.is_symlink(), "{} is not a real directory", path.display());
    Ok(())
}

fn run_systemctl(args: &[&str]) -> anyhow::Result<()> {
    let out = Command::new(tool("systemctl"))
        .args(args)
        .env("LC_ALL", "C")
        .current_dir("/")
        .stdin(Stdio::null())
        .output()?;
    if !out.status.success() {
        anyhow::bail!(
            "systemctl {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn apply_keep(size: Option<&str>, days: Option<u64>, why: &str) -> anyhow::Result<Value> {
    let dropin = Path::new(JOURNALD_DROPIN);
    if size == Some("default") {
        let mut removed = false;
        if let Ok(meta) = fs::symlink_metadata(dropin) {
            anyhow::ensure!(!meta.is_symlink() && meta.is_file(), "{JOURNALD_DROPIN} is not a regular file");
            root_alone(dropin).map_err(anyhow::Error::msg)?;
            fs::remove_file(dropin)?;
            if let Ok(d) = File::open(JOURNALD_DROPIN_DIR) {
                let _ = d.sync_all();
            }
            removed = true;
        }
        run_systemctl(&["restart", "systemd-journald.service"])?;
        note(
            0,
            &format!("logs_change keep default (removed={removed}): {why}"),
        );
        return Ok(json!({
            "changed": removed,
            "preview": false,
            "action": "keep",
            "file": JOURNALD_DROPIN,
            "removed": removed,
            "message": if removed {
                format!("Removed {JOURNALD_DROPIN} and restarted systemd-journald.service. The system default limit applies again.")
            } else {
                format!("{JOURNALD_DROPIN} was already absent; systemd-journald.service restarted.")
            }
        }));
    }

    let size_norm = size
        .map(valid_size)
        .transpose()
        .map_err(|f| anyhow::anyhow!("{}", f.text))?;
    if let Some(d) = days {
        valid_days(d).map_err(|f| anyhow::anyhow!("{}", f.text))?;
    }
    ensure_root_dir(Path::new(JOURNALD_DROPIN_DIR))?;
    let content = format_keep_dropin(size_norm.as_ref().map(|(s, _)| s.as_str()), days, why);
    write_whole(dropin, content.as_bytes(), 0o644, None, |_| Ok(()))?;
    run_systemctl(&["restart", "systemd-journald.service"])?;
    note(
        0,
        &format!(
            "logs_change keep size={:?} days={:?}: {why}",
            size_norm.as_ref().map(|(s, _)| s.as_str()),
            days
        ),
    );
    Ok(json!({
        "changed": true,
        "preview": false,
        "action": "keep",
        "file": JOURNALD_DROPIN,
        "size": size_norm.map(|(s, _)| s),
        "days": days,
        "message": format!("Updated {JOURNALD_DROPIN} and restarted systemd-journald.service. To undo: logs_change(action=\"keep\", size=\"default\", why=\"...\").")
    }))
}

fn apply_limit(service: &str, lines: u64, why: &str) -> anyhow::Result<Value> {
    let unit = valid_limit_unit(service).map_err(|f| anyhow::anyhow!("{}", f.text))?;
    let burst = valid_burst(lines).map_err(|f| anyhow::anyhow!("{}", f.text))?;
    ensure_unit_exists(&unit).map_err(|f| anyhow::anyhow!("{}", f.text))?;
    root_alone(Path::new(SYSTEM_UNITS_DIR)).map_err(anyhow::Error::msg)?;
    let dir = Path::new(SYSTEM_UNITS_DIR).join(format!("{unit}.d"));
    ensure_root_dir(&dir)?;
    let file = dir.join(UNIT_DROPIN_FILE);
    let content = format_limit_dropin(burst, why);
    write_whole(&file, content.as_bytes(), 0o644, None, |_| Ok(()))?;
    run_systemctl(&["daemon-reload"])?;
    note(
        0,
        &format!("logs_change limit {unit} {burst}/30s: {why}"),
    );
    Ok(json!({
        "changed": true,
        "preview": false,
        "action": "limit",
        "service": unit,
        "lines": burst,
        "file": file.display().to_string(),
        "message": format!(
            "Limited {unit} to {burst} lines per 30 seconds in {} and reloaded systemd. Note: this treats the symptom; repair {unit} itself to stop the flood. To undo: logs_change(action=\"unlimit\", service=\"{unit}\", why=\"...\").",
            file.display()
        )
    }))
}

fn apply_unlimit(service: &str, why: &str) -> anyhow::Result<Value> {
    let unit = valid_limit_unit(service).map_err(|f| anyhow::anyhow!("{}", f.text))?;
    root_alone(Path::new(SYSTEM_UNITS_DIR)).map_err(anyhow::Error::msg)?;
    let dir = Path::new(SYSTEM_UNITS_DIR).join(format!("{unit}.d"));
    let file = dir.join(UNIT_DROPIN_FILE);
    let mut removed = false;
    if let Ok(meta) = fs::symlink_metadata(&file) {
        anyhow::ensure!(!meta.is_symlink() && meta.is_file(), "{} is not a regular file", file.display());
        root_alone(&file).map_err(anyhow::Error::msg)?;
        fs::remove_file(&file)?;
        removed = true;
        // Remove the .d directory only if now empty.
        if let Ok(mut entries) = fs::read_dir(&dir) {
            if entries.next().is_none() {
                let _ = fs::remove_dir(&dir);
            }
        }
        run_systemctl(&["daemon-reload"])?;
    }
    note(
        0,
        &format!("logs_change unlimit {unit} (removed={removed}): {why}"),
    );
    Ok(json!({
        "changed": removed,
        "preview": false,
        "action": "unlimit",
        "service": unit,
        "file": file.display().to_string(),
        "removed": removed,
        "message": if removed {
            format!("Removed {} and reloaded systemd.", file.display())
        } else {
            format!("{} was not present; nothing changed.", file.display())
        }
    }))
}

fn apply_clean_up(size: Option<&str>, days: Option<u64>, why: &str) -> anyhow::Result<Value> {
    let size_norm = size
        .map(valid_size)
        .transpose()
        .map_err(|f| anyhow::anyhow!("{}", f.text))?;
    if let Some(d) = days {
        valid_days(d).map_err(|f| anyhow::anyhow!("{}", f.text))?;
    }
    let before = disk_usage_bytes().map(|(b, _)| b).unwrap_or(0);
    let (oldest_before, _, _) = journal_bounds();
    // Never pass --rotate so the active journal file is always preserved.
    let mut args = vec!["--no-pager".to_string()];
    if let Some((s, _)) = &size_norm {
        args.push(format!("--vacuum-size={s}"));
    }
    if let Some(d) = days {
        args.push(format!("--vacuum-time={d}d"));
    }
    let (code, _, stderr) = run_short(&args).map_err(|f| anyhow::anyhow!("{}", f.text))?;
    if code != 0 {
        anyhow::bail!("journalctl vacuum failed: {}", stderr.trim());
    }
    let after = disk_usage_bytes().map(|(b, _)| b).unwrap_or(0);
    let (oldest_after, _, _) = journal_bounds();
    let freed = before.saturating_sub(after);
    note(
        0,
        &format!(
            "logs_change clean_up size={:?} days={:?} freed={}B: {why}",
            size_norm.as_ref().map(|(s, _)| s.as_str()),
            days,
            freed
        ),
    );
    Ok(json!({
        "changed": freed > 0,
        "preview": false,
        "action": "clean_up",
        "before_bytes": before,
        "after_bytes": after,
        "freed_bytes": freed,
        "oldest_before": oldest_before,
        "oldest_after": oldest_after,
        "message": format!(
            "Cleaned archived journal files (active file kept): freed {} MiB ({} MiB -> {} MiB). Oldest entry now: {}.",
            freed / (1024 * 1024),
            before / (1024 * 1024),
            after / (1024 * 1024),
            oldest_after.map(fmt_utc_or_local).unwrap_or_else(|| "unknown".to_string())
        )
    }))
}
