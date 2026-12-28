//! What a command that root runs for a person needs: whose account it is for,
//! files that only root can have written, a line in the log, and how the person
//! types it. [`crate::grant`] and [`crate::messages`] use it.

use crate::account::{self, close_from, user_info};
use crate::host::{self, as_admin, Admin};
use crate::ops;
use anyhow::{bail, Context};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixDatagram;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

/// What a person types after `sudo` to start this program: `recmcp` where
/// sudo, which looks in the system's folders only, would find this one by that
/// name, else its whole path. The rule [`give`] writes names whichever ran.
pub fn typed() -> String {
    let program = crate::program();
    match (
        fs::canonicalize(ops::tool("recmcp")),
        fs::canonicalize(program),
    ) {
        (Ok(found), Ok(this)) if found == this => "recmcp".to_string(),
        _ => program.display().to_string(),
    }
}

/// `recmcp REST` as the person types it who has to be root for it, with `sudo`
/// or `doas` ([`as_admin`]).
pub fn this_as_admin(rest: &str) -> String {
    if cfg!(not(feature = "system")) {
        // Root of the container is whoever may start a program in it.
        return format!("podman exec -it acornoci recmcp {rest}");
    }
    as_admin(&format!("{} {rest}", typed()))
}

/// What this process got from whoever used sudo or doas, and needs none of: the
/// programs it starts find their own way.
pub(crate) fn as_root() -> anyhow::Result<()> {
    unsafe { libc::umask(0o022) };
    std::env::set_current_dir("/").context("could not go to /")?;
    close_from(3).context("could not close the files this program was given")
}

/// Who used sudo or doas, as it says it: sudo by number, doas by name.
pub(crate) enum User {
    Number(u32),
    Name(String),
}

/// Each of them sets its own variable itself, whatever the caller had in it,
/// but may let the other one's through as the caller set it. On a system with
/// sudo only sudo's counts. On one with doas either may have started this
/// program, so a single one is from the tool that ran, and two leave it open:
/// then, as with none, or with a number that is none, there is no answer.
pub(crate) fn who_used() -> Option<User> {
    let number = |uid: OsString| uid.to_str()?.parse().ok().map(User::Number);
    let sudo = std::env::var_os("SUDO_UID");
    match host::admin() {
        Admin::Sudo => number(sudo?),
        Admin::Doas => match (sudo, std::env::var_os("DOAS_USER")) {
            (Some(uid), None) => number(uid),
            (None, Some(name)) => name.into_string().ok().map(User::Name),
            _ => None,
        },
    }
}

/// The account a grant is for: the one that was named, else the one that used
/// sudo or doas ([`who_used`]).
pub(crate) fn account_of(named: Option<&str>) -> anyhow::Result<(u32, String)> {
    let with = host::admin().name();
    let whose = || {
        format!("Whose agent is it? Run this with {with} from that account, or name it with `--account NAME`.")
    };
    let user = match named {
        Some(name) => User::Name(name.to_string()),
        // The container has one account of a person's.
        None if cfg!(not(feature = "system")) => User::Name(crate::account::CONTAINERS.to_string()),
        None => who_used().with_context(whose)?,
    };
    let (uid, name) = match user {
        User::Name(name) => {
            let account = account::named(&name)?
                .ok_or_else(|| anyhow::anyhow!("There is no account `{name}` here."))?;
            (account.uid, name)
        }
        User::Number(uid) => {
            let info = user_info(uid).with_context(|| format!("{uid} is no account here."))?;
            (uid, info.name)
        }
    };
    if user_info(uid).map(|info| info.name).as_deref() != Some(name.as_str()) {
        bail!("The account `{name}` shares its number {uid} with another one, so nobody could tell whose agent it is.");
    }
    // Root and the system's own below 1000; the passing ones of systemd, and
    // `nobody`, at the top of the first 65536.
    if uid < 1000 || (61184..=65535).contains(&uid) || uid == u32::MAX {
        bail!("`{name}` is an account of the system's own, not a person's. Name a person's account: `--account NAME`.");
    }
    // These stand in the rules as they are. One in capitals would be an alias
    // in sudo's, and others mean something else.
    let first = |byte: u8| byte.is_ascii_lowercase() || byte == b'_';
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte);
    if !name.bytes().next().is_some_and(first) || !name.bytes().all(plain) || name.len() > 64 {
        bail!("The name `{name}` would mean something else in a {with} rule, so it can have no grant. An account with a name of small letters, digits, `_`, `.` and `-` can.");
    }
    Ok((uid, name))
}

/// Where a path leads, if root alone decides that and what is there: each
/// folder, link and file on the way is root's, and nobody else can write to it
/// (an access list that lets somebody shows in the mode as well). Of what does
/// not exist, the folders that do count: nobody else can make it.
pub(crate) fn root_alone(path: &Path) -> Result<PathBuf, String> {
    let mut here = PathBuf::from("/");
    let mut ahead: Vec<OsString> = Vec::new();
    let mut links = 0;
    let shown = path.display();
    if !path.is_absolute() {
        return Err(format!("{shown} is not a whole path"));
    }
    let push = |ahead: &mut Vec<OsString>, path: &Path| {
        ahead.extend(path.components().rev().filter_map(|part| match part {
            Component::Normal(name) => Some(name.to_owned()),
            Component::ParentDir => Some("..".into()),
            _ => None,
        }))
    };
    push(&mut ahead, path);
    let others = |at: &Path, about: &fs::Metadata| {
        if about.uid() != 0 {
            return Err(format!(
                "{} belongs to another account than root",
                at.display()
            ));
        }
        // A link has no mode of its own; its folder says who can replace it.
        if !about.is_symlink() && about.mode() & 0o022 != 0 {
            return Err(format!("others than root can write to {}", at.display()));
        }
        Ok(())
    };
    let look = |at: &Path| fs::symlink_metadata(at);
    others(
        &here,
        &look(&here).map_err(|error| format!("/ cannot be read ({error})"))?,
    )?;
    while let Some(next) = ahead.pop() {
        if next == ".." {
            here.pop();
            continue;
        }
        let at = here.join(&next);
        let about = match look(&at) {
            Ok(about) => about,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(ahead.iter().rev().fold(at, |at, part| at.join(part)));
            }
            Err(error) => return Err(format!("{} cannot be read ({error})", at.display())),
        };
        others(&at, &about)?;
        if !about.is_symlink() {
            here = at;
            continue;
        }
        links += 1;
        if links > 40 {
            return Err(format!("{shown} leads through too many links"));
        }
        let target = fs::read_link(&at)
            .map_err(|error| format!("{} cannot be read ({error})", at.display()))?;
        if target.is_absolute() {
            here = PathBuf::from("/");
        }
        push(&mut ahead, &target);
    }
    Ok(here)
}

fn random_hex8() -> io::Result<String> {
    let mut bytes = [0u8; 8];
    let mut off = 0;
    while off < bytes.len() {
        let got = unsafe {
            libc::getrandom(
                bytes[off..].as_mut_ptr().cast(),
                bytes.len() - off,
                0,
            )
        };
        if got < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        off += got as usize;
    }
    let mut hex = String::with_capacity(16);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// A file that has its name only once it is whole, on the disk, and what
/// `check` says it should be. Until then its name ends in `.<hex>.new`: sudo
/// reads no rule from a file with a dot in its name, and doas none without
/// `.conf`.
pub(crate) fn write_whole(
    path: &Path,
    bytes: &[u8],
    mode: u32,
    group: Option<u32>,
    check: impl Fn(&Path) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let (mut file, new) = {
        let mut created = None;
        for _ in 0..16 {
            let suffix = random_hex8()
                .with_context(|| format!("could not write {}", path.display()))?;
            let mut candidate = path.as_os_str().to_owned();
            candidate.push(format!(".{suffix}.new"));
            let candidate = PathBuf::from(candidate);
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&candidate)
            {
                Ok(file) => {
                    created = Some((file, candidate));
                    break;
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("could not write {}", path.display()));
                }
            }
        }
        created.with_context(|| format!("could not write {}", path.display()))?
    };
    let written = (|| -> anyhow::Result<()> {
        file.write_all(bytes)?;
        if let Some(gid) = group {
            std::os::unix::fs::fchown(&file, None, Some(gid))
                .with_context(|| format!("could not give {} to the account", new.display()))?;
        }
        file.set_permissions(Permissions::from_mode(mode))?;
        file.sync_all()?;
        drop(file);
        check(&new)?;
        fs::rename(&new, path)?;
        sync_folder(path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&new);
    }
    written.with_context(|| format!("could not write {}", path.display()))
}

pub(crate) fn sync_folder(path: &Path) -> anyhow::Result<()> {
    if let Some(folder) = path.parent() {
        File::open(folder)?.sync_all()?;
    }
    Ok(())
}

/// One line in the system's log about what an account was given or did. The
/// folders of runs keep the newest only, and this keeps all.
pub(crate) fn note(uid: u32, what: &str) {
    let name = user_info(uid).map_or("nobody".to_string(), |info| info.name);
    let line = format!("recmcp[{}]: {name} ({uid}): {what}", std::process::id());
    // What an agent sent stays one line.
    let line = line.replace(
        |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
        " ",
    );
    #[cfg(feature = "system")]
    if let Err(error) = crate::grant::record(&line) {
        // `eprintln` would end the program where nobody reads it.
        let _ = writeln!(io::stderr(), "recmcp: {} was not written: {error:#}", crate::grant::RECORD);
    }
    // Not with the C library's `syslog`, which cuts a line off at 1 KiB.
    let line = format!("<{}>{line}", libc::LOG_AUTHPRIV | libc::LOG_NOTICE);
    let _ = UnixDatagram::unbound().and_then(|log| {
        log.set_write_timeout(Some(Duration::from_secs(2)))?;
        log.send_to(line.as_bytes(), "/dev/log")
    });
}
