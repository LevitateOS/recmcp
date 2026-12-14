//! The account this process runs as, and becoming another one.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// How long the system's account sources may take over one account.
const ACCOUNT_PATIENCE: Duration = Duration::from_secs(10);

/// Become `name` for good, before anything is read: its groups, gid and uid,
/// no new rights, an environment of its own with what `pass_env` names, and
/// closed to the account's other programs. `recmcp` does this when root starts
/// it; a process that is not root stays who it is.
pub fn become_account(name: &str, _pass_env: &[String]) -> anyhow::Result<()> {
    anyhow::bail!("changing to the account {name} is not built yet (brief 3)")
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
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut found = std::ptr::null_mut();
    let mut buffer = vec![0u8; 4096];
    loop {
        let error = unsafe {
            libc::getpwuid_r(
                uid,
                &mut entry,
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut found,
            )
        };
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
    Some(UserInfo {
        name: text(entry.pw_name),
        home: PathBuf::from(text(entry.pw_dir)),
        shell: PathBuf::from(text(entry.pw_shell)),
    })
}

/// The uid this process acts as.
pub fn euid() -> u32 {
    unsafe { libc::geteuid() }
}
