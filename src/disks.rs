//! Which disks of this computer are nearly full: `system` lists them, and
//! `disk_nearly_full` of `events` tells of a new one. In a container that is all
//! there is to tell, and `recmcp events` is here.

use crate::run::unix_secs;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How often the file systems are looked at: nothing tells when one fills up.
const DISKS_EVERY: Duration = Duration::from_secs(60);
/// Below this many percent a disk counts as no longer nearly full, so that one
/// that goes up and down around the limit is not told each time.
const ROOM_AGAIN: u64 = 88;

pub(crate) struct Disks {
    /// The devices that were nearly full at the last look. None before the
    /// first: what is so then is not news.
    full: Option<HashSet<String>>,
    /// The ones that were nearly full at the first look, for `holding`.
    held: Vec<Full>,
    /// When to look again.
    pub(crate) due: Instant,
}

/// One that is nearly full: its device, when that was seen, and what is told.
pub(crate) struct Full {
    #[cfg_attr(not(feature = "system"), allow(dead_code))]
    pub(crate) device: String,
    pub(crate) at: u64,
    pub(crate) data: Value,
}

/// One file system: its device, and where it is mounted.
struct Mounted {
    device: String,
    at: PathBuf,
}

impl Disks {
    pub(crate) fn new() -> Disks {
        Disks {
            full: None,
            held: Vec::new(),
            due: Instant::now(),
        }
    }

    /// The file systems of this computer's own disks, each once.
    fn mounted() -> Vec<Mounted> {
        let table = std::fs::read("/proc/self/mountinfo").unwrap_or_default();
        let mut found: Vec<Mounted> = Vec::new();
        for line in table.split(|byte| *byte == b'\n') {
            let fields: Vec<&[u8]> = line.split(|byte| *byte == b' ').collect();
            let Some(dash) = fields.iter().position(|field| *field == b"-") else {
                continue;
            };
            let (Some(device), Some(at), Some(kind)) =
                (fields.get(2), fields.get(4), fields.get(dash + 1))
            else {
                continue;
            };
            // A container has its files in an overlay, and its disk is where that is.
            let kind = String::from_utf8_lossy(kind);
            if !(real_disk(&kind) || cfg!(not(feature = "system")) && kind == "overlay") || far(&kind) {
                continue;
            }
            let at = PathBuf::from(std::ffi::OsStr::from_bytes(&unescaped(at)));
            // A person's stick: it is made to be filled, and its name, which a
            // stranger may have given it, is part of the path.
            if at.starts_with("/run/media") || at.starts_with("/media") {
                continue;
            }
            let device = String::from_utf8_lossy(device).into_owned();
            // The shortest of its places, as `df` names it.
            match found.iter_mut().find(|known| known.device == device) {
                Some(known) if at.as_os_str().len() < known.at.as_os_str().len() => known.at = at,
                Some(_) => {}
                None => found.push(Mounted { device, at }),
            }
        }
        found
    }
}

/// The file systems behind a network, where a look can wait for ever.
fn far(kind: &str) -> bool {
    matches!(
        kind,
        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "ceph" | "9p" | "afs" | "lustre" | "autofs"
    ) || (kind.starts_with("fuse.") && !matches!(kind, "fuse.ext4" | "fuse.ntfs" | "fuse.exfat"))
}

/// A path of `mountinfo`, where a space is `\040`.
fn unescaped(text: &[u8]) -> Vec<u8> {
    let mut plain = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some((first, more)) = rest.split_first() {
        let code = (*first == b'\\' && more.len() >= 3)
            .then(|| std::str::from_utf8(&more[..3]).ok())
            .flatten()
            .and_then(|digits| u8::from_str_radix(digits, 8).ok());
        match code {
            Some(byte) => {
                plain.push(byte);
                rest = &more[3..];
            }
            None => {
                plain.push(*first);
                rest = more;
            }
        }
    }
    plain
}

impl Disks {
    /// The disks that became nearly full since the last look.
    pub(crate) fn look(&mut self) -> Vec<Full> {
        self.due = Instant::now() + DISKS_EVERY;
        let mut news = Vec::new();
        let mut full = HashSet::new();
        for Mounted { device, at } in Disks::mounted() {
            let Some(room) = Room::of(&at) else {
                continue;
            };
            let was = self
                .full
                .as_ref()
                .is_some_and(|full| full.contains(&device));
            let nearly = nearly_full(room.used, room.free);
            let still = was && percent(room.used, room.free) >= ROOM_AGAIN;
            if nearly.is_none() && !still {
                continue;
            }
            if let Some(percent) = nearly.filter(|_| !was) {
                // What is so at the first look is not news.
                let list = match self.full {
                    Some(_) => &mut news,
                    None => &mut self.held,
                };
                list.push(Full {
                    device: device.clone(),
                    at: unix_secs(),
                    data: json!({
                        "mount": shown(&at),
                        "percent": percent,
                        "size_bytes": room.size,
                        "free_bytes": room.free,
                    }),
                });
            }
            full.insert(device);
        }
        self.full = Some(full);
        news
    }

    /// The ones that are nearly full already, before the first look.
    pub(crate) fn holding(&mut self) -> Vec<Full> {
        self.look();
        std::mem::take(&mut self.held)
    }
}

/// A path in plain characters.
fn shown(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .take(200)
        .map(|each| {
            if each.is_ascii_alphanumeric() || "/._-+@:".contains(each) {
                each
            } else {
                '?'
            }
        })
        .collect()
}

/// The size of a file system as `df` counts it, in bytes.
struct Room {
    size: u64,
    used: u64,
    free: u64,
}

impl Room {
    fn of(at: &Path) -> Option<Room> {
        let path = std::ffi::CString::new(at.as_os_str().as_bytes()).ok()?;
        let mut says: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(path.as_ptr(), &mut says) } != 0 {
            return None;
        }
        #[allow(clippy::unnecessary_cast)]
        let (block, blocks, free, ours) = (
            says.f_frsize as u64,
            says.f_blocks as u64,
            says.f_bfree as u64,
            says.f_bavail as u64,
        );
        Some(Room {
            size: blocks.saturating_mul(block),
            used: blocks.saturating_sub(free).saturating_mul(block),
            free: ours.saturating_mul(block),
        })
    }
}

/// The file systems that are real disks, not what the system makes up.
pub(crate) fn real_disk(fs_type: &str) -> bool {
    !matches!(fs_type, "tmpfs" | "devtmpfs" | "ramfs" | "squashfs" | "erofs" | "iso9660" | "udf" | "overlay" | "efivarfs" | "proc" | "sysfs" | "cgroup2")
}

/// How full a file system is, as `df` says it: of what an ordinary account may
/// use, because the rest is kept for root.
pub(crate) fn percent(used: u64, free: u64) -> u64 {
    let room = used.saturating_add(free);
    if room == 0 { 0 } else { used.saturating_mul(100).div_ceil(room) }
}

/// How full it is, in percent, when that needs attention.
pub(crate) fn nearly_full(used: u64, free: u64) -> Option<u64> {
    Some(percent(used, free)).filter(|percent| *percent >= 90)
}

/// `recmcp events` in a container: one JSON line for each disk that is nearly
/// full, first what holds already (`held`), until standard input closes. The
/// lines are those of a full system.
#[cfg(not(feature = "system"))]
pub fn print() -> anyhow::Result<()> {
    use std::io::{self, Read, Write};
    let line = |full: Full, held: bool| {
        let mut said = json!({ "event": "disk_nearly_full", "at": full.at, "data": full.data });
        if held {
            said["held"] = json!(true);
        }
        let mut output = io::stdout().lock();
        writeln!(output, "{said}").and_then(|()| output.flush()).is_ok()
    };
    let mut disks = Disks::new();
    if !disks.holding().into_iter().all(|full| line(full, true)) {
        return Ok(());
    }
    loop {
        let left = disks.due.saturating_duration_since(Instant::now());
        let mut input = libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 };
        let ready = unsafe { libc::poll(&mut input, 1, left.as_millis() as i32 + 1) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                return Err(anyhow::anyhow!("could not wait: {error}"));
            }
        } else if ready > 0 {
            // Whatever is written there is thrown away; its end is ours.
            match io::stdin().read(&mut [0u8; 4096]) {
                Ok(0) => return Ok(()),
                Err(error) if error.kind() != io::ErrorKind::Interrupted => return Ok(()),
                _ => {}
            }
        } else if !disks.look().into_iter().all(|full| line(full, false)) {
            return Ok(());
        }
    }
}
