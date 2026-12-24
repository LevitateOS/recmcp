//! How root's helper gets out of the caller's reach where no system manager
//! does it: on OpenRC. Behind the feature `system`.
//!
//! What doas starts has root's rights and everything else from whoever used
//! doas: the session with its terminal, open files, limits, ignored signals,
//! priority, processors, control group. With those a caller could stop a change
//! halfway or make a part of it fail. So the process that doas started only
//! passes the request on ([`crate::helper`]), to a process that has a session of
//! its own from its first moment and calls [`settle`] before it reads anything.
//!
//! [`settle`] first sets all of it anew, and no step says whether it worked: what
//! counts is the look at the end, which compares this process with the first one
//! of the system. Some of what a program can set for good crosses doas too and
//! cannot be taken back; there the look finds it and nothing is changed.

use crate::account::close_from;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The kernel's limits, `RLIMIT_CPU` to `RLIMIT_RTTIME`.
const LIMITS: std::ops::Range<i64> = 0..16;

/// One call of the kernel's with its number and arguments, past the C library:
/// musl has no call of its own for some of these, and says so of others.
macro_rules! kernel {
    ($call:expr $(, $argument:expr)*) => {
        unsafe { libc::syscall($call $(, $argument as libc::c_long)*) }
    };
}

/// The limits of a process, 0 for this one: how much now, and at most.
fn limit(pid: i64, which: i64) -> Option<[u64; 2]> {
    let mut found = [0u64; 2];
    let read = kernel!(libc::SYS_prlimit64, pid, which, 0, found.as_mut_ptr());
    (read == 0).then_some(found)
}

/// What has to go before anything else works: the caller's limits, signals and
/// open files. It opens nothing, since they may have allowed no file at all.
pub(crate) fn loosen() {
    for which in LIMITS {
        if let Some(first) = limit(1, which) {
            kernel!(libc::SYS_prlimit64, 0, which, first.as_ptr(), 0);
        }
    }
    // As the kernel has it: what is done, flags, restorer, mask. The C library
    // keeps some signals to itself, which a caller may have ignored as well.
    let default = [0u64; 4];
    for signal in 1..=64 {
        // Rust's own: a pipe that nobody reads is an error and not the end.
        if signal != libc::SIGPIPE {
            kernel!(libc::SYS_rt_sigaction, signal, default.as_ptr(), 0, 8);
        }
    }
    let none = 0u64;
    kernel!(
        libc::SYS_rt_sigprocmask,
        libc::SIG_SETMASK,
        &none as *const u64,
        0,
        8
    );
    let _ = close_from(3);
}

/// Leave behind what came from the caller, and see that it is gone. One thread
/// may exist and no more, and standard input and output are the helper's own.
/// An error is why nothing may be changed from here.
pub(crate) fn settle() -> Result<(), String> {
    loosen();
    unsafe {
        // The process that started this one made the session. Without that, as
        // when root types the command, the look below sees the terminal.
        libc::setsid();
        libc::umask(0o022);
        libc::setgroups(0, std::ptr::null());
        libc::setresgid(0, 0, 0);
        // What `uname` says, and how the kernel counts and maps.
        libc::personality(0);
    }
    std::env::set_current_dir("/").map_err(|error| format!("could not go to / ({error})"))?;
    settings();
    schedule();
    for name in ["oom_score_adj", "coredump_filter"] {
        if let Ok(first) = fs::read_to_string(format!("/proc/1/{name}")) {
            // The kernel shows the filter without the `0x` that it reads.
            let first = match name {
                "coredump_filter" => format!("0x{}", first.trim()),
                _ => first.trim().to_string(),
            };
            let _ = fs::write(format!("/proc/self/{name}"), first);
        }
    }
    // Whose sign-in this is from, for the audit: nobody's, as at the start.
    let _ = fs::write("/proc/self/loginuid", u32::MAX.to_string());
    own_group()?;
    compare()
}

/// The settings of a process that its children have too, and that starting a
/// program does not undo.
fn settings() {
    const PR_SET_THP_DISABLE: i64 = 41;
    const PR_CAP_AMBIENT: i64 = 47;
    const PR_CAP_AMBIENT_CLEAR_ALL: i64 = 4;
    const KEYCTL_JOIN_SESSION_KEYRING: i64 = 1;
    const CAPABILITIES_V3: u32 = 0x2008_0522;
    // Reading the clock may have been made a fault.
    kernel!(
        libc::SYS_prctl,
        libc::PR_SET_TSC,
        libc::PR_TSC_ENABLE,
        0,
        0,
        0
    );
    kernel!(libc::SYS_prctl, libc::PR_SET_TIMERSLACK, 50_000, 0, 0, 0);
    kernel!(libc::SYS_prctl, PR_SET_THP_DISABLE, 0, 0, 0, 0);
    kernel!(
        libc::SYS_prctl,
        libc::PR_MCE_KILL,
        libc::PR_MCE_KILL_CLEAR,
        0,
        0,
        0
    );
    kernel!(
        libc::SYS_prctl,
        PR_CAP_AMBIENT,
        PR_CAP_AMBIENT_CLEAR_ALL,
        0,
        0,
        0
    );
    // Effective, permitted and inheritable, twice: the last ones go.
    let header = [CAPABILITIES_V3, 0];
    let mut held = [0u32; 6];
    if kernel!(libc::SYS_capget, header.as_ptr(), held.as_mut_ptr()) == 0 {
        (held[2], held[5]) = (0, 0);
        kernel!(libc::SYS_capset, header.as_ptr(), held.as_ptr());
    }
    // A new session keyring, with none of the caller's keys.
    kernel!(libc::SYS_keyctl, KEYCTL_JOIN_SESSION_KEYRING, 0);
}

/// The order and the place in which this process runs, as the first one has.
fn schedule() {
    /// `struct sched_attr`: the ordinary policy, nice 0, and no bounds on how
    /// fast the processor may go for it.
    #[repr(C)]
    struct Attributes {
        size: u32,
        policy: u32,
        flags: u64,
        nice: i32,
        priority: u32,
        deadline: [u64; 3],
        least: u32,
        most: u32,
    }
    const WITH_BOUNDS: u64 = 0x20 | 0x40;
    let mut ordinary = Attributes {
        size: 56,
        policy: 0,
        flags: WITH_BOUNDS,
        nice: 0,
        priority: 0,
        deadline: [0; 3],
        least: u32::MAX,
        most: u32::MAX,
    };
    if kernel!(
        libc::SYS_sched_setattr,
        0,
        &ordinary as *const Attributes,
        0
    ) != 0
    {
        // A kernel that knows no such bounds.
        (ordinary.flags, ordinary.least, ordinary.most) = (0, 0, 0);
        kernel!(
            libc::SYS_sched_setattr,
            0,
            &ordinary as *const Attributes,
            0
        );
    }
    let first = kernel!(libc::SYS_getpriority, libc::PRIO_PROCESS, 1);
    // The kernel answers with 20 less the priority.
    kernel!(libc::SYS_setpriority, libc::PRIO_PROCESS, 0, 20 - first);
    let mut processors = [0u64; 128];
    let size = std::mem::size_of_val(&processors);
    let read = kernel!(
        libc::SYS_sched_getaffinity,
        1,
        size,
        processors.as_mut_ptr()
    );
    if read > 0 {
        kernel!(libc::SYS_sched_setaffinity, 0, read, processors.as_ptr());
    }
    // Which memory, and the disk's order: as the process's priority says.
    kernel!(libc::SYS_set_mempolicy, 0, 0, 0);
    kernel!(libc::SYS_ioprio_set, 1, 0, 0);
}

/// Out of the caller's control group, which ends or waits with their session:
/// into one of its own in the hierarchy of version 2, and to the top of each one
/// of version 1, as OpenRC does for a service. Nothing where none is mounted.
fn own_group() -> Result<(), String> {
    let mounts = fs::read_to_string("/proc/self/mountinfo")
        .map_err(|error| format!("/proc/self/mountinfo cannot be read ({error})"))?;
    for line in mounts.lines() {
        let Some((place, kind)) = line.split_once(" - ") else {
            continue;
        };
        let place = Path::new(place.split(' ').nth(4).unwrap_or_default());
        if !place.starts_with("/sys/fs/cgroup") {
            continue;
        }
        let into = |group: &Path| fs::write(group.join("cgroup.procs"), "0");
        let moved = match kind.split(' ').next() {
            Some("cgroup") => into(place),
            Some("cgroup2") => {
                let group: PathBuf = place.join(format!("recmcp.{}", std::process::id()));
                let mut moved = Err(io::ErrorKind::NotFound.into());
                // Another helper may clear this one away before anybody is in
                // it, as the next lines do with those that have ended.
                for _ in 0..3 {
                    for old in fs::read_dir(place).into_iter().flatten().flatten() {
                        if old.file_name().to_string_lossy().starts_with("recmcp.") {
                            // The kernel keeps one that somebody is in.
                            let _ = fs::remove_dir(old.path());
                        }
                    }
                    moved = fs::create_dir(&group).and_then(|()| into(&group));
                    if moved.is_ok() {
                        break;
                    }
                }
                moved
            }
            _ => continue,
        };
        moved.map_err(|error| {
            format!(
                "it could not leave the caller's control group in {} ({error})",
                place.display()
            )
        })?;
    }
    Ok(())
}

/// What the kernel says of a process, by name.
fn status(pid: &str) -> Result<BTreeMap<String, String>, String> {
    let path = format!("/proc/{pid}/status");
    Ok(fs::read_to_string(&path)
        .map_err(|error| format!("{path} cannot be read ({error})"))?
        .lines()
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_string(), value.trim().to_string()))
        .collect())
}

/// That nothing here is other than in the system's first process, whom no caller
/// reaches.
fn compare() -> Result<(), String> {
    const PR_GET_SECUREBITS: i64 = 27;
    const PR_GET_MDWE: i64 = 66;
    let mut differs: Vec<String> = Vec::new();
    let mut same = |what: &str, same: bool| {
        if !same {
            differs.push(what.to_string());
        }
    };
    for which in LIMITS {
        let ours = limit(0, which);
        same(
            &format!("limit {which}"),
            ours.is_some() && ours == limit(1, which),
        );
    }
    let (ours, first) = (status("self")?, status("1")?);
    for name in [
        "NoNewPrivs",
        "Seccomp",
        "Seccomp_filters",
        "CapInh",
        "CapPrm",
        "CapEff",
        "CapBnd",
        "CapAmb",
        "Cpus_allowed",
        "Mems_allowed",
        "THP_enabled",
    ] {
        same(name, ours.get(name) == first.get(name));
    }
    // The first process may hold signals back for itself. Here none is, and
    // none is ignored but the one that Rust ignores.
    let signals = |name: &str| {
        ours.get(name)
            .and_then(|mask| u64::from_str_radix(mask, 16).ok())
            .unwrap_or(u64::MAX)
    };
    same("held signals", signals("SigBlk") == 0);
    same(
        "ignored signals",
        signals("SigIgn") & !(1 << (libc::SIGPIPE - 1)) == 0,
    );
    let spaces = fs::read_dir("/proc/1/ns")
        .map_err(|error| format!("/proc/1/ns cannot be read ({error})"))?;
    for space in spaces.flatten() {
        let name = space.file_name();
        let of =
            |pid: &str| fs::read_link(Path::new("/proc").join(pid).join("ns").join(&name)).ok();
        same(
            &format!("namespace {}", name.to_string_lossy()),
            of("self").is_some() && of("self") == of("1"),
        );
    }
    let root = |path: &str| {
        fs::metadata(path)
            .map(|about| (about.dev(), about.ino()))
            .ok()
    };
    same(
        "root folder",
        root("/").is_some() && root("/") == root("/proc/1/root/"),
    );
    // Behind the name in brackets: state, parent, group, session, terminal.
    let terminal = fs::read_to_string("/proc/self/stat").ok().and_then(|stat| {
        let (_, rest) = stat.rsplit_once(')')?;
        rest.split_whitespace().nth(4).map(str::to_string)
    });
    same("terminal", terminal.as_deref() == Some("0"));
    for (what, call) in [
        ("priority", libc::SYS_getpriority),
        ("priority on the disk", libc::SYS_ioprio_get),
    ] {
        // Both take what kind of number follows: 0 and 1 are a process.
        let kind = i64::from(call == libc::SYS_ioprio_get);
        same(what, kernel!(call, kind, 0) == kernel!(call, kind, 1));
    }
    same(
        "scheduling",
        kernel!(libc::SYS_sched_getscheduler, 0) == kernel!(libc::SYS_sched_getscheduler, 1),
    );
    let oom = |pid: &str| fs::read_to_string(format!("/proc/{pid}/oom_score_adj")).ok();
    same("place when memory runs out", oom("self") == oom("1"));
    same(
        "personality",
        unsafe { libc::personality(0xffff_ffff) } == 0,
    );
    same(
        "securebits",
        kernel!(libc::SYS_prctl, PR_GET_SECUREBITS, 0, 0, 0, 0) == 0,
    );
    // No memory may become a program any more: a caller can say so for all that
    // comes after it, and nobody can take it back. An older kernel has no such
    // thing and answers with an error.
    same(
        "ban on new program memory",
        kernel!(libc::SYS_prctl, PR_GET_MDWE, 0, 0, 0, 0) <= 0,
    );
    let mut clock: i32 = libc::PR_TSC_ENABLE;
    kernel!(
        libc::SYS_prctl,
        libc::PR_GET_TSC,
        &mut clock as *mut i32,
        0,
        0,
        0
    );
    same("access to the clock", clock == libc::PR_TSC_ENABLE);
    if differs.is_empty() {
        return Ok(());
    }
    Err(format!(
        "root's helper could not get free of the program that called it. It still differs from the system's first process in: {}",
        differs.join(", ")
    ))
}
