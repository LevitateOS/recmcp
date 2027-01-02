//! Where this computer and the release channel stand: `computer_state` and
//! `channel_state` of `recupdate check --json` and `check --offline --json`
//! (recupdate's docs/states.md). recupdate works the two words out; here each
//! only gets its sentence, for a person (the pages, recweb) and for an agent.
//! A word this program does not know is said to be unknown.

use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Computer {
    Installing,
    CutOffFiles,
    CutOffBoot,
    PartlyInstalled,
    FallbackKernel,
    RestartDue,
    Settled,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Refused,
    NotReached,
    NotChecked,
    Newer,
    NothingNewer,
    Unknown,
}

impl Computer {
    /// Of a report of recupdate.
    pub fn of(check: &Value) -> Computer {
        match check["computer_state"].as_str() {
            Some("installing") => Computer::Installing,
            Some("cut_off_files") => Computer::CutOffFiles,
            Some("cut_off_boot") => Computer::CutOffBoot,
            Some("partly_installed") => Computer::PartlyInstalled,
            Some("fallback_kernel") => Computer::FallbackKernel,
            Some("restart_due") => Computer::RestartDue,
            Some("settled") => Computer::Settled,
            _ => Computer::Unknown,
        }
    }

    /// Nothing on this computer stands in the way of "up to date".
    pub fn whole(self) -> bool {
        matches!(self, Computer::RestartDue | Computer::Settled)
    }

    /// An update stopped and has to be finished.
    pub fn cut_off(self) -> bool {
        matches!(self, Computer::CutOffFiles | Computer::CutOffBoot)
    }
}

impl Channel {
    /// Of a report of recupdate.
    pub fn of(check: &Value) -> Channel {
        match check["channel_state"].as_str() {
            Some("refused") => Channel::Refused,
            Some("not_reached") => Channel::NotReached,
            Some("not_checked") => Channel::NotChecked,
            Some("newer") => Channel::Newer,
            Some("nothing_newer") => Channel::NothingNewer,
            _ => Channel::Unknown,
        }
    }
}

/// The newer release a report names: not the installed one, partly installed.
pub fn newer(check: &Value) -> Option<&Value> {
    let available = &check["available"];
    let installed = available["unfinished"].as_array().is_some_and(|names| !names.is_empty());
    (matches!(Channel::of(check), Channel::Newer | Channel::NotReached)
        && available.is_object()
        && !installed)
        .then_some(available)
}

/// The packages of the release before, while the installed one is partly installed.
fn unfinished(check: &Value) -> String {
    check["available"]["unfinished"]
        .as_array()
        .map(|names| {
            names
                .iter()
                .filter_map(Value::as_str)
                .take(20)
                .map(|name| crate::clean::clean(name, 80))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn word(check: &Value, key: &str) -> String {
    crate::clean::clean(check[key].as_str().unwrap_or_default(), 60)
}

/// Title and sentence for a person about this computer; none while it is settled.
pub fn computer_for_person(check: &Value) -> Option<(&'static str, String)> {
    let (title, text) = match Computer::of(check) {
        Computer::Installing => (
            "Installing an update",
            "The update is being installed. Leave the computer on.".to_string(),
        ),
        Computer::CutOffFiles => (
            "An update did not finish",
            "Some files of this system are new and some are old. Finish the update.".to_string(),
        ),
        Computer::CutOffBoot => (
            "An update did not finish",
            "The new files are installed, but the computer still starts with the kernel from before. Finish the update.".to_string(),
        ),
        Computer::PartlyInstalled => (
            "Partly installed",
            format!(
                "The system itself is updated; some programs still have to be: {}. Finish the update.",
                unfinished(check)
            ),
        ),
        Computer::FallbackKernel => (
            "Running the previous kernel",
            "This computer started with an older kernel entry instead of the installed release's kernel. Restart to try the updated kernel, or reinstall the update to repair it.".to_string(),
        ),
        Computer::RestartDue => (
            "Restart to finish",
            "The update is installed. Restart the computer, so that the updated kernel and services run.".to_string(),
        ),
        Computer::Settled => return None,
        Computer::Unknown => (
            "The state of this computer is unknown",
            format!(
                "recupdate answered \"{}\", which is not known here. Whether this system is up to date is not known.",
                word(check, "computer_state")
            ),
        ),
    };
    Some((title, text))
}

/// Title and sentence for a person about the channel. None when nothing is
/// newer and the computer has something to finish: "up to date" needs both.
pub fn channel_for_person(check: &Value) -> Option<(&'static str, String)> {
    let found = newer(check).map(|release| {
        crate::clean::clean(release["version"].as_str().unwrap_or_default(), 40)
    });
    let (title, text) = match Channel::of(check) {
        Channel::Refused => (
            "Updates cannot be trusted",
            "The list of updates was refused, so no update is shown.".to_string(),
        ),
        Channel::NotReached => (
            "Could not look for updates",
            match found {
                Some(version) => format!("The last look for updates did not work. Check the network and try again. Release {version} was found before that."),
                None => "The last look for updates did not work. Check the network and try again.".to_string(),
            },
        ),
        Channel::NotChecked => ("Not looked yet", "Nobody has looked for updates yet.".to_string()),
        Channel::Newer => ("An update is available", "A newer version is available.".to_string()),
        Channel::NothingNewer => {
            if !Computer::of(check).whole() {
                return None;
            }
            ("Up to date", "This is the newest version.".to_string())
        }
        Channel::Unknown => (
            "Unknown answer about updates",
            format!(
                "recupdate answered \"{}\", which is not known here. Whether a newer release exists is not known.",
                word(check, "channel_state")
            ),
        ),
    };
    Some((title, text))
}

/// The two, as the answer of `release.known` carries them for the pages.
pub fn said(check: &Value) -> Value {
    let say = |said: Option<(&str, String)>| said.map(|(title, text)| json!({"title": title, "text": text}));
    json!({"computer": say(computer_for_person(check)), "channel": say(channel_for_person(check))})
}

/// The sentence for an agent about this computer; none while it is settled.
/// `one_root` picks the command that finishes an update.
pub fn computer_for_agent(check: &Value, one_root: bool) -> Option<String> {
    let finish = if one_root { "sudo recupdate apply" } else { "sudo recab update" };
    Some(match Computer::of(check) {
        Computer::Installing => "`recupdate apply` runs now. Start no second one and change no system software; read `system` again when it ends (`recupdate check --offline --json`).".to_string(),
        Computer::CutOffFiles => format!("An update stopped before all files were in. `prepare_root` with `what` `update` goes on where it stopped, after the person says yes (`{finish}` in a terminal)."),
        Computer::CutOffBoot => format!("The files of an update are in and the boot entry is not written. Before a restart, `prepare_root` with `what` `update` does that step, after the person says yes (`{finish}` in a terminal)."),
        Computer::PartlyInstalled => format!("The release is partly installed: the packages {} are of the release before. `prepare_root` with `what` `update` finishes it (`{finish}` in a terminal).", unfinished(check)),
        Computer::FallbackKernel => format!(
            "The computer booted an older kernel entry (`{}`) instead of the installed release's kernel. Check boot logs for why the newer kernel did not start before restarting or running `{finish} --reinstall`.",
            word(check, "fallback_kernel")
        ),
        Computer::RestartDue => "A restart is due: the release is installed, and what runs is from before it. Tell the person; do not restart by yourself. `restart` does it, after the person says yes.".to_string(),
        Computer::Settled => return None,
        Computer::Unknown => format!("recupdate says this computer is in the state `{}`, which recmcp does not know. Whether the system is whole or up to date is not known.", word(check, "computer_state")),
    })
}

/// The sentence for an agent about the channel.
pub fn channel_for_agent(check: &Value) -> String {
    match Channel::of(check) {
        Channel::Refused => format!(
            "The update channel was refused: {}. Whether a newer release exists is not known. Do not say that nothing is newer.",
            crate::clean::clean(check["channel"]["error"].as_str().unwrap_or_default(), 300)
        ),
        Channel::NotReached => format!(
            "The channel was not reached at {}. {}",
            word(check, "attempted_at"),
            match newer(check) {
                Some(release) => format!(
                    "Release {} was found before that.",
                    crate::clean::clean(release["version"].as_str().unwrap_or_default(), 40)
                ),
                None => "Whether a newer release exists is not known.".to_string(),
            }
        ),
        Channel::NotChecked => "Nothing is known of the channel: nobody has looked. `recupdate check --json` looks.".to_string(),
        Channel::Newer => "The channel has a release newer than the installed one.".to_string(),
        Channel::NothingNewer => "The channel has nothing newer than the installed release.".to_string(),
        Channel::Unknown => format!(
            "recupdate says the channel is `{}`, which recmcp does not know. Whether a newer release exists is not known.",
            word(check, "channel_state")
        ),
    }
}
