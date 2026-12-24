//! What runs this computer, systemd or OpenRC, what gives a person root's
//! rights on it, sudo or doas, and so the commands a person is told to type.
//!
//! recmcp is one program for all systems and finds this out when it runs.
//! Every command in a text for a person is made here: [`as_admin`] for one that
//! needs root, [`service_command`] for one about a service. What recmcp starts
//! its own root helper with is [`starter`].

use crate::ops::tool;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Init {
    Systemd,
    Openrc,
    /// Neither, as in a container.
    Other,
}

/// What started this system and keeps its services.
pub fn init() -> Init {
    if Path::new("/run/systemd/system").is_dir() {
        Init::Systemd
    } else if Path::new("/run/openrc").is_dir() && Path::new(&tool("rc-service")).exists() {
        Init::Openrc
    } else {
        Init::Other
    }
}

/// What gives root's rights to whoever may have them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Admin {
    Sudo,
    Doas,
}

impl Admin {
    pub fn name(self) -> &'static str {
        match self {
            Admin::Sudo => "sudo",
            Admin::Doas => "doas",
        }
    }
}

/// Which of the two this system goes by, and a person types: doas where OpenRC
/// runs it and doas is there, else sudo.
pub fn admin() -> Admin {
    if init() == Init::Openrc && Path::new(&tool("doas")).exists() {
        Admin::Doas
    } else {
        Admin::Sudo
    }
}

/// Whether this process is in a mark of recagent's: the control group
/// `/agent.slice/agent-UID-N.service` itself, not one below it. It only chooses
/// which program is tried ([`starter`]), so it grants nothing. No check of the
/// cgroup namespace goes with it: an ordinary account cannot read the
/// namespaces of process 1.
pub fn in_mark() -> bool {
    let Ok(groups) = std::fs::read_to_string("/proc/self/cgroup") else {
        return false;
    };
    let mut paths = groups
        .split('\n')
        .filter_map(|line| line.strip_prefix("0::"));
    let (Some(path), None) = (paths.next(), paths.next()) else {
        return false;
    };
    let number = |text: &str| {
        !text.is_empty()
            && text.bytes().all(|byte| byte.is_ascii_digit())
            && (text == "0" || !text.starts_with('0'))
    };
    path.strip_prefix("/agent.slice/agent-")
        .and_then(|unit| unit.strip_suffix(".service")?.split_once('-'))
        .is_some_and(|(uid, n)| {
            number(uid) && number(n) && uid.parse::<u32>().is_ok_and(|uid| uid != 0)
        })
}

/// What starts the root helper: [`admin`], but sudo in a mark on a system with
/// doas where sudo is there too, so that recagent notices it.
pub fn starter() -> Admin {
    match admin() {
        Admin::Doas if in_mark() && Path::new(&tool("sudo")).exists() => Admin::Sudo,
        admin => admin,
    }
}

/// One command as a person types it who has to be root for it:
/// `recmcp allow change` is `sudo recmcp allow change`, or `doas` in its place.
/// Of two commands joined with `&&`, each goes through here.
pub fn as_admin(command: &str) -> String {
    format!("{} {command}", admin().name())
}

/// The command for a service, without what gives root's rights. `action` is one
/// of `start`, `stop`, `restart`, `enable` and `disable`. On OpenRC a service has
/// no suffix, and `sshd.service` is `sshd`.
pub fn service_command(action: &str, name: &str) -> String {
    if init() != Init::Openrc {
        return format!("systemctl {action} {name}");
    }
    let name = name.strip_suffix(".service").unwrap_or(name);
    match action {
        "enable" => format!("rc-update add {name} default"),
        "disable" => format!("rc-update del {name} default"),
        _ => format!("rc-service {name} {action}"),
    }
}
