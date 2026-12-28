//! The account this process runs as, and becoming another one.

use anyhow::Context;
use std::ffi::{CString, OsString};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// How long the system's account sources may take over one account.
const ACCOUNT_PATIENCE: Duration = Duration::from_secs(10);

/// Close this process to the other programs of its account: no tracing, no
/// look at its memory, its environment or its descriptors. First in every
/// process of recmcp, since starting a program undoes it.
pub fn keep_to_itself() -> anyhow::Result<()> {
    prctl(libc::PR_SET_DUMPABLE, 0)
        .map(|_| ())
        .context("could not close this process to other programs")
}

/// One setting of this process. The kernel reads every argument as a long.
fn prctl(setting: i32, value: libc::c_ulong) -> io::Result<i32> {
    const NONE: libc::c_ulong = 0;
    let answer = unsafe { libc::prctl(setting, value, NONE, NONE, NONE) };
    checked(answer).map(|()| answer)
}

/// Become `name` for good, where root started this program, before anything is
/// read: its groups, gid and uid, no right of root's kept and none to be had
/// again, and its home. One thread may exist and no more.
///
/// Everything this process starts afterwards is that account's too. What else
/// it inherited goes in [`settle`].
pub fn become_account(name: &str) -> anyhow::Result<()> {
    let account = named(name)?
        .ok_or_else(|| anyhow::anyhow!("There is no account `{name}` here to run as."))?;
    if account.uid == 0 || account.gid == 0 || !account.home.is_absolute() {
        anyhow::bail!("The account `{name}` is not an ordinary one with a home of its own.");
    }
    // Never root's group, whatever the system's list says.
    let mut groups = groups_of(&account)?;
    groups.retain(|group| *group != 0);

    // Neither a set-user-ID program nor one with capabilities of its own gives
    // any of it back.
    prctl(libc::PR_SET_NO_NEW_PRIVS, 1).context("could not give up new rights for good")?;
    prctl(libc::PR_SET_KEEPCAPS, 0).context("could not give up root's rights")?;
    // As far as this root may; what follows does not depend on it.
    let mut bset_dropped = true;
    for capability in 0..64 {
        match prctl(libc::PR_CAPBSET_READ, capability) {
            Ok(present) if present > 0 => {
                if prctl(libc::PR_CAPBSET_DROP, capability).is_err() {
                    bset_dropped = false;
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    unsafe {
        checked(libc::setgroups(groups.len(), groups.as_ptr()))
            .and_then(|()| checked(libc::setresgid(account.gid, account.gid, account.gid)))
            .and_then(|()| checked(libc::setresuid(account.uid, account.uid, account.uid)))
            .map_err(|error| cannot_become(name, &error))?;
    }
    drop_capabilities().context("could not give up root's rights")?;
    // The kernel set this back when the account changed.
    keep_to_itself()?;
    ordinary_for_good(&account, &groups, bset_dropped)?;

    std::env::set_var("HOME", &account.home);
    Ok(())
}

/// What an engine has to give, in the words of someone who starts containers.
fn cannot_become(name: &str, error: &io::Error) -> anyhow::Error {
    anyhow::anyhow!(
        "recmcp does not run as root, and this container does not let it become the account `{name}` ({error}).\n\
         Nothing was started. One of these helps:\n\
         - The container was made without some rights, as with `--cap-drop`: start recmcp as that account, with `exec -i -u {name}` in place of `exec -i`.\n\
         - A rootless engine gave the container one account only: give your own account a range of ids in /etc/subuid and /etc/subgid on the computer, then make the container again."
    )
}

pub(crate) struct Account {
    name: CString,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
    home: PathBuf,
}

pub(crate) fn named(name: &str) -> anyhow::Result<Option<Account>> {
    let name = CString::new(name)?;
    let found = passwd_entry(|entry, buffer, length, found| unsafe {
        libc::getpwnam_r(name.as_ptr(), entry, buffer, length, found)
    });
    Ok(found.map(|(uid, gid, info)| Account {
        name,
        uid,
        gid,
        home: info.home,
    }))
}

fn groups_of(account: &Account) -> anyhow::Result<Vec<u32>> {
    let mut groups = vec![0; 64];
    loop {
        let mut count = groups.len() as i32;
        let enough = unsafe {
            libc::getgrouplist(
                account.name.as_ptr(),
                account.gid,
                groups.as_mut_ptr(),
                &mut count,
            )
        };
        if enough >= 0 {
            groups.truncate(count.max(0) as usize);
            return Ok(groups);
        }
        if groups.len() > 64 * 1024 {
            anyhow::bail!("could not read the groups of this account");
        }
        groups.resize(groups.len() * 4, 0);
    }
}

/// The name of this process's account where it is not in `wheel`, and so no
/// administrator. None where it is one, or where that cannot be told.
#[cfg(feature = "system")]
pub(crate) fn no_administrator() -> Option<String> {
    let mut entry: libc::group = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    let mut buffer = vec![0u8; 64 * 1024];
    let error = unsafe {
        libc::getgrnam_r(
            c"wheel".as_ptr(),
            &mut entry,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut found,
        )
    };
    if error != 0 || found.is_null() {
        return None;
    }
    // The kernel allows an account this many groups.
    let mut groups = vec![0; 65536];
    let count = unsafe { libc::getgroups(groups.len() as i32, groups.as_mut_ptr()) };
    groups.truncate(usize::try_from(count).ok()?);
    if unsafe { libc::getegid() } == entry.gr_gid || groups.contains(&entry.gr_gid) {
        return None;
    }
    user_info(euid()).map(|info| info.name)
}

fn checked(result: i32) -> io::Result<()> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// The version of the capability calls that takes two words a set.
const CAPABILITIES_V3: u32 = 0x2008_0522;

/// Effective, permitted and inheritable, and with them the ambient ones. A
/// change of the uid does this too, unless whoever started root said otherwise.
fn drop_capabilities() -> io::Result<()> {
    let header = [CAPABILITIES_V3, 0];
    let none = [0u32; 6];
    checked(unsafe { libc::syscall(libc::SYS_capset, header.as_ptr(), none.as_ptr()) } as i32)
}

fn capbset_is_empty() -> bool {
    for capability in 0..64 {
        match prctl(libc::PR_CAPBSET_READ, capability) {
            Ok(present) if present > 0 => return false,
            Ok(_) => {}
            Err(_) => break,
        }
    }
    true
}

/// See that it is done, instead of believing it: every id, the groups, the
/// capabilities, and that there is no way back.
fn ordinary_for_good(
    account: &Account,
    groups: &[u32],
    bset_dropped: bool,
) -> anyhow::Result<()> {
    let mut uids = [0u32; 3];
    let mut gids = [0u32; 3];
    let mut header = [CAPABILITIES_V3, 0];
    let mut held = [u32::MAX; 6];
    let mut now = vec![0u32; groups.len() + 1];
    let done = unsafe {
        checked(libc::getresuid(&mut uids[0], &mut uids[1], &mut uids[2]))?;
        checked(libc::getresgid(&mut gids[0], &mut gids[1], &mut gids[2]))?;
        checked(libc::syscall(libc::SYS_capget, header.as_mut_ptr(), held.as_mut_ptr()) as i32)?;
        let count = libc::getgroups(now.len() as i32, now.as_mut_ptr());
        checked(count)?;
        now.truncate(count as usize);
        uids == [account.uid; 3]
            && gids == [account.gid; 3]
            && held == [0; 6]
            && (!bset_dropped || capbset_is_empty())
            && !now.contains(&0)
            && now.len() <= groups.len()
            && prctl(libc::PR_GET_NO_NEW_PRIVS, 0)? == 1
            && prctl(libc::PR_GET_DUMPABLE, 0)? == 0
            && libc::setresuid(0, 0, 0) < 0
            && libc::setresgid(0, 0, 0) < 0
    };
    if !done {
        anyhow::bail!("recmcp could not give up root's rights completely, and does not run with some of them.");
    }
    Ok(())
}

/// The proxy variables, as programs read them: in small letters and in
/// capitals.
const PROXIES: &[&str] = &[
    "http_proxy",
    "https_proxy",
    "ftp_proxy",
    "all_proxy",
    "no_proxy",
];

/// Where programs are when nothing says it.
pub(crate) const USUAL_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The programs Recipe installed for this account, under its home.
const OWN_PROGRAMS: &str = ".local/share/recipe/profile/bin";

/// Leave behind what this process inherited, for itself and for everything it
/// starts: every variable of the environment but `PATH`, `HOME`, `LANG`, `TZ`,
/// the proxies and what `pass_env` names; every open file but the standard
/// three; the folder it was started in; the umask. With `dev` the variables of
/// `program` stay too, as `RECMCP_RECIPE`. One thread may exist and no more.
pub fn settle(program: &str, pass_env: &[String], dev: bool) -> anyhow::Result<()> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|home| home.is_absolute())
        .or_else(|| user_info(euid()).map(|info| info.home))
        .filter(|home| home.is_absolute())
        .ok_or_else(|| anyhow::anyhow!("This account has no home."))?;
    let path = own_path(&home, std::env::var_os("PATH"));

    let own = format!("{}_", program.to_uppercase());
    let stays = |name: &str| {
        matches!(name, "LANG" | "TZ")
            || PROXIES
                .iter()
                .any(|proxy| name == *proxy || name == proxy.to_uppercase())
            || pass_env.iter().any(|passed| passed == name)
            || (dev && name.starts_with(&own))
    };
    for (name, _) in std::env::vars_os().collect::<Vec<_>>() {
        if !name.to_str().is_some_and(stays) {
            std::env::remove_var(name);
        }
    }
    std::env::set_var("HOME", home);
    std::env::set_var("PATH", path);
    if std::env::var_os("LANG").is_none() {
        std::env::set_var("LANG", "C.UTF-8");
    }

    unsafe { libc::umask(0o022) };
    std::env::set_current_dir("/").context("could not go to /")?;
    close_from(3).context("could not close the files this program was given")
}

/// The account's own programs first, then the folders that were named whole.
fn own_path(home: &Path, inherited: Option<OsString>) -> OsString {
    let own = home.join(OWN_PROGRAMS);
    let inherited = inherited
        .filter(|path| !path.is_empty())
        .unwrap_or_else(|| USUAL_PATH.into());
    let others = std::env::split_paths(&inherited)
        .filter(|folder| folder.is_absolute() && *folder != own)
        .collect::<Vec<_>>();
    std::env::join_paths(std::iter::once(own.clone()).chain(others))
        .unwrap_or_else(|_| USUAL_PATH.into())
}

/// The one account of a person's that the container has.
pub const CONTAINERS: &str = "acorn";

pub(crate) fn close_from(first: u32) -> io::Result<()> {
    let closed =
        checked(unsafe { libc::syscall(libc::SYS_close_range, first, u32::MAX, 0) as i32 });
    if closed.is_ok() {
        return closed;
    }
    // A kernel, or an engine's filter, without that call.
    let open: Vec<i32> = std::fs::read_dir("/proc/self/fd")?
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .filter(|fd| *fd >= first as i32)
        .collect();
    for fd in open {
        // One of them was the folder just read, and is closed already.
        unsafe { libc::close(fd) };
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct UserInfo {
    pub name: String,
    pub home: PathBuf,
    pub shell: PathBuf,
}

/// The account behind a uid.
pub fn user_info(uid: u32) -> Option<UserInfo> {
    local_account(uid).or_else(|| system_account(uid))
}

/// An account of LDAP or SSSD. A static program reads `/etc/passwd` and no
/// more, so the system's own `getent` is asked.
fn system_account(uid: u32) -> Option<UserInfo> {
    let getent = ["/usr/bin/getent", "/bin/getent"]
        .into_iter()
        .find(|path| Path::new(path).is_file())?;
    let mut child = Command::new(getent)
        .args(["passwd", &uid.to_string()])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    if !ended_well(&mut child) {
        return None;
    }
    let mut line = String::new();
    BufReader::new(stdout.take(64 * 1024))
        .read_line(&mut line)
        .ok()?;
    let fields: Vec<&str> = line.trim_end_matches('\n').split(':').collect();
    let &[name, _, found, _, _, home, shell] = fields.as_slice() else {
        return None;
    };
    (found == uid.to_string()).then(|| UserInfo {
        name: name.to_string(),
        home: PathBuf::from(home),
        shell: PathBuf::from(shell),
    })
}

/// Whether it ended with 0 in time; if not in time, it is killed.
fn ended_well(child: &mut Child) -> bool {
    let until = Instant::now() + ACCOUNT_PATIENCE;
    while Instant::now() < until {
        if let Ok(Some(status)) = child.try_wait() {
            return status.success();
        }
        thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}

fn local_account(uid: u32) -> Option<UserInfo> {
    passwd_entry(|entry, buffer, length, found| unsafe {
        libc::getpwuid_r(uid, entry, buffer, length, found)
    })
    .map(|(_, _, info)| info)
}

/// What one of the C library's questions about an account found, with its uid
/// and gid.
fn passwd_entry(
    ask: impl Fn(*mut libc::passwd, *mut libc::c_char, usize, *mut *mut libc::passwd) -> i32,
) -> Option<(u32, u32, UserInfo)> {
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    let mut buffer = vec![0u8; 4096];
    loop {
        let error = ask(
            &mut entry,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
            &mut found,
        );
        if error != libc::ERANGE || buffer.len() > 1024 * 1024 {
            break;
        }
        buffer.resize(buffer.len() * 4, 0);
    }
    if found.is_null() {
        return None;
    }
    let text = |pointer: *const libc::c_char| -> String {
        if pointer.is_null() {
            String::new()
        } else {
            unsafe { std::ffi::CStr::from_ptr(pointer) }
                .to_string_lossy()
                .into_owned()
        }
    };
    Some((
        entry.pw_uid,
        entry.pw_gid,
        UserInfo {
            name: text(entry.pw_name),
            home: PathBuf::from(text(entry.pw_dir)),
            shell: PathBuf::from(text(entry.pw_shell)),
        },
    ))
}

/// The uid this process acts as.
pub fn euid() -> u32 {
    unsafe { libc::geteuid() }
}
