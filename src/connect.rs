//! `recmcp connect`: puts this server in the settings of the agent programs of
//! the account that runs it, and takes it out again.
//!
//! Codex reads a file for the whole system and leaves the last word to the
//! person, so the system's image carries the entry for it and this only reads
//! that file. For the others no such file exists (Claude Code's takes over the
//! person's own servers, OpenCode's cannot be switched off by the person), so
//! this goes into the account's settings. For each program it works so:
//!
//! - it adds nothing where an entry is, also one the person changed;
//! - it adds nothing where the person took the entry out: it remembers, in the
//!   account's state folder, which programs it connected, and an entry that is
//!   gone from one of them was taken out by the person;
//! - it changes a settings file whole or not at all, keeps every other byte of
//!   it, keeps its permissions, follows a link only to a file of the account,
//!   and leaves a file it cannot read as it is, with a line that says why;
//! - where a program's own command fails, the run of the unit (`--quiet`)
//!   tries again for some minutes: an installer may still be at work.
//!
//! No model is called and no program is started but the agent programs' own
//! `mcp` commands of Claude Code and Codex, and `opencode --version`.

mod json;

use anyhow::Context;
use json::Document;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The most a settings file may be: a larger one is not one.
const LARGEST: u64 = 8 * 1024 * 1024;
/// How long a program's own `mcp` command may take.
const PATIENCE: Duration = Duration::from_secs(30);
/// Claude Code's commands are told to wait up to a minute for its own lock on
/// its settings file, and get that minute and the usual time.
const CLAUDE_LOCK_WAIT: (&str, &str) = ("CLAUDE_CODE_CONFIG_LOCK_WAIT_MS", "60000");
const CLAUDE_PATIENCE: Duration = Duration::from_secs(90);
/// How long one run waits for another: longer than its slowest command.
const LOCK_PATIENCE: Duration = Duration::from_secs(120);
/// The seconds before each new try of a command that failed, two minutes in
/// all: an installer that downloads slowly.
const PAUSES: [u64; 5] = [4, 8, 16, 32, 60];

/// What `recmcp connect` is told.
#[derive(Debug, clap::Args)]
pub struct Asked {
    /// Only these programs. Without: all that are installed.
    #[arg(value_enum)]
    programs: Vec<Agent>,

    /// Show, for each program, whether this server is connected, instead of
    /// connecting it.
    #[arg(long, conflicts_with_all = ["remove", "again"])]
    list: bool,

    /// Take the server out of their settings, and never put it back by itself.
    #[arg(long, conflicts_with = "again")]
    remove: bool,

    /// Connect again where it was taken out.
    #[arg(long)]
    again: bool,

    // systemd runs this by itself from a unit, AcornOS from a login script.
    #[arg(long, help = quiet_help())]
    quiet: bool,
}

/// What `--quiet` says of itself.
fn quiet_help() -> String {
    let runs = if crate::host::init() == crate::host::Init::Openrc {
        "login script"
    } else {
        "unit"
    };
    format!("Say only what was changed and what is wrong: for the {runs} that runs this by itself")
}

#[derive(Debug, Clone, Copy, PartialEq, clap::ValueEnum)]
enum Agent {
    Claude,
    Codex,
    Opencode,
    Pi,
    Muse,
    Antigravity,
    Gemini,
    Cursor,
    Copilot,
    Zed,
    Windsurf,
    ClaudeDesktop,
    Cline,
    Kiro,
    Amp,
    Droid,
    Qwen,
    Crush,
    Kilo,
}

const ALL: [Agent; 19] = [
    Agent::Claude,
    Agent::Codex,
    Agent::Opencode,
    Agent::Pi,
    Agent::Muse,
    Agent::Antigravity,
    Agent::Gemini,
    Agent::Cursor,
    Agent::Copilot,
    Agent::Zed,
    Agent::Windsurf,
    Agent::ClaudeDesktop,
    Agent::Cline,
    Agent::Kiro,
    Agent::Amp,
    Agent::Droid,
    Agent::Qwen,
    Agent::Crush,
    Agent::Kilo,
];

/// A program whose settings are JSON with one table of servers: all that this
/// needs to know of it, from its maker's documentation (read 2026-12-22).
struct Plain {
    /// The programs that read the file. One of them is enough.
    binaries: &'static [&'static str],
    /// A variable that names the folder of the file instead.
    variable: Option<&'static str>,
    /// The folder, in the home, or in the settings folder after `CONFIG/`.
    folder: &'static str,
    /// The names the file may have. The first that is there, else the first.
    files: &'static [&'static str],
    /// The table of servers in it.
    table: &'static str,
    shape: Shape,
}

/// How an entry is written.
#[derive(Clone, Copy)]
enum Shape {
    /// `command` and `args`.
    Bare,
    /// And `"type": "stdio"`.
    Stdio,
    /// `"type": "local"`, and the tools the model may see: all.
    Copilot,
    /// `"type": "local"`, and the command as a list.
    List,
}

impl Shape {
    fn entry(self, server: &str) -> serde_json::Value {
        match self {
            Shape::Bare => serde_json::json!({ "command": server, "args": [] }),
            Shape::Stdio => serde_json::json!({ "type": "stdio", "command": server, "args": [] }),
            Shape::Copilot => {
                serde_json::json!({ "type": "local", "command": server, "args": [], "tools": ["*"] })
            }
            Shape::List => {
                serde_json::json!({ "type": "local", "command": [server], "enabled": true })
            }
        }
    }
}

impl Plain {
    fn path(&self, context: &Account) -> PathBuf {
        let named = self
            .variable
            .and_then(std::env::var_os)
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute());
        let dir = named.unwrap_or_else(|| match self.folder.strip_prefix("CONFIG/") {
            Some(rest) => config_home(context).join(rest),
            None => context.home.join(self.folder),
        });
        self.files
            .iter()
            .map(|file| dir.join(file))
            .find(|path| path.symlink_metadata().is_ok())
            .unwrap_or_else(|| dir.join(self.files[0]))
    }
}

impl Agent {
    /// The name in the state file and on the command line.
    fn id(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Opencode => "opencode",
            Agent::Pi => "pi",
            Agent::Muse => "muse",
            Agent::Antigravity => "antigravity",
            Agent::Gemini => "gemini",
            Agent::Cursor => "cursor",
            Agent::Copilot => "copilot",
            Agent::Zed => "zed",
            Agent::Windsurf => "windsurf",
            Agent::ClaudeDesktop => "claude-desktop",
            Agent::Cline => "cline",
            Agent::Kiro => "kiro",
            Agent::Amp => "amp",
            Agent::Droid => "droid",
            Agent::Qwen => "qwen",
            Agent::Crush => "crush",
            Agent::Kilo => "kilo",
        }
    }

    /// The programs that are looked for.
    fn binaries(self) -> &'static [&'static str] {
        match self {
            Agent::Claude => &["claude"],
            Agent::Codex => &["codex"],
            Agent::Opencode => &["opencode"],
            Agent::Pi => &["pi"],
            Agent::Muse => &["muse"],
            _ => self.plain().map_or(&[], |plain| plain.binaries),
        }
    }

    /// None for the programs that need more than an entry in a table.
    fn plain(self) -> Option<Plain> {
        let plain = |binaries, folder, files, table, shape| Plain {
            binaries,
            variable: None,
            folder,
            files,
            table,
            shape,
        };
        let servers = "mcpServers";
        Some(match self {
            Agent::Claude | Agent::Codex | Agent::Opencode | Agent::Pi | Agent::Muse => {
                return None
            }
            // Not Gemini CLI's file, though the folder is the same.
            Agent::Antigravity => plain(
                &["antigravity", "antigravity-ide", "agy"],
                ".gemini/config",
                &["mcp_config.json"],
                servers,
                Shape::Bare,
            ),
            Agent::Gemini => plain(
                &["gemini"],
                ".gemini",
                &["settings.json"],
                servers,
                Shape::Bare,
            ),
            // Grok Build, which Cursor is called now, reads the same file.
            Agent::Cursor => plain(
                &["cursor", "cursor-agent", "grok"],
                ".cursor",
                &["mcp.json"],
                servers,
                Shape::Stdio,
            ),
            // VS Code reads Copilot's file.
            Agent::Copilot => Plain {
                variable: Some("COPILOT_HOME"),
                ..plain(
                    &["copilot", "code"],
                    ".copilot",
                    &["mcp-config.json"],
                    servers,
                    Shape::Copilot,
                )
            },
            Agent::Zed => plain(
                &["zed", "zeditor"],
                "CONFIG/zed",
                &["settings.json"],
                "context_servers",
                Shape::Bare,
            ),
            Agent::Windsurf => plain(
                &["windsurf", "devin"],
                "CONFIG/devin",
                &["mcp_config.json"],
                servers,
                Shape::Bare,
            ),
            Agent::ClaudeDesktop => plain(
                &["claude-desktop"],
                "CONFIG/Claude",
                &["claude_desktop_config.json"],
                servers,
                Shape::Bare,
            ),
            Agent::Cline => plain(
                &["cline"],
                ".cline/data/settings",
                &["cline_mcp_settings.json"],
                servers,
                Shape::Bare,
            ),
            Agent::Kiro => plain(
                &["kiro", "kiro-cli"],
                ".kiro/settings",
                &["mcp.json"],
                servers,
                Shape::Bare,
            ),
            // One key with a dot in it.
            Agent::Amp => plain(
                &["amp"],
                ".config/amp",
                &["settings.json", "settings.jsonc"],
                "amp.mcpServers",
                Shape::Bare,
            ),
            Agent::Droid => plain(&["droid"], ".factory", &["mcp.json"], servers, Shape::Bare),
            Agent::Qwen => Plain {
                variable: Some("QWEN_HOME"),
                ..plain(&["qwen"], ".qwen", &["settings.json"], servers, Shape::Bare)
            },
            Agent::Crush => Plain {
                variable: Some("CRUSH_GLOBAL_CONFIG"),
                ..plain(
                    &["crush"],
                    "CONFIG/crush",
                    &["crush.json"],
                    "mcp",
                    Shape::Stdio,
                )
            },
            Agent::Kilo => Plain {
                variable: Some("KILO_CONFIG_DIR"),
                ..plain(
                    &["kilo"],
                    "CONFIG/kilo",
                    &["kilo.json", "kilo.jsonc"],
                    "mcp",
                    Shape::List,
                )
            },
        })
    }
}

/// What a program's settings say about this server.
enum Entry {
    /// The settings are there and have no entry.
    Absent,
    /// There is no settings file at all (a fresh start): nothing was taken out.
    NoFile,
    There {
        /// The person's own setting turns it off.
        off: bool,
        /// Only the system's file has it (Codex).
        by_system: bool,
    },
}

/// The system's own file for Codex, which carries the entry on the image.
const CODEX_SYSTEM_FILE: &str = "/etc/codex/config.toml";

pub fn main(asked: Asked) -> anyhow::Result<()> {
    if crate::account::euid() == 0 {
        anyhow::bail!(
            "recmcp connect works on the settings of one account, and not as root. Run it as that account."
        );
    }
    let home = home()?;
    let context = Account {
        name: server_name(),
        program: crate::program().to_path_buf(),
        home,
    };
    let chosen: Vec<Agent> = if asked.programs.is_empty() {
        ALL.to_vec()
    } else {
        asked.programs.clone()
    };

    // A person who typed it gets the answer at once.
    let pauses: &[u64] = if asked.quiet && !asked.list && !asked.remove {
        &PAUSES
    } else {
        &[]
    };
    let mut tries = 0;
    // Programs whose command failed: all that did, and those still to connect.
    let mut failed_before: Vec<Agent> = Vec::new();
    let mut pending: Vec<Agent> = Vec::new();
    let mut told: Vec<String> = Vec::new();
    loop {
        // One run at a time for the account: the unit and a login may meet.
        // Reading changes nothing, and waits for nobody. Not held in a pause:
        // another run need not wait for this one's next try.
        let lock = if asked.list { None } else { Some(lock()?) };
        let mut state = State::read()?;

        // A change that comes while this runs may not start it again (systemd
        // does not queue it): look at the folders before and after, and go over
        // the programs once more when they changed. So does every new try.
        let passes = if asked.list || asked.remove { 1 } else { 5 };
        let mut failed = false;
        let mut failures: Vec<(Agent, String)> = Vec::new();
        let mut quiet_lines: Vec<String> = Vec::new();
        for _ in 0..passes {
            let dirs = search_dirs(&context.home);
            let before = fingerprint(&context);
            quiet_lines.clear();
            for &agent in &chosen {
                // Its next try comes after a pause, not with the next pass.
                if failures.iter().any(|(failing, _)| *failing == agent) {
                    continue;
                }
                let line = if asked.list {
                    list_one(&context, &state, agent)
                } else if asked.remove {
                    remove_one(&context, &mut state, agent)
                } else {
                    if asked.again && failed_before.is_empty() {
                        state.removed.retain(|id| id != agent.id());
                    }
                    let again = asked.again && agent == Agent::Codex;
                    match again.then(|| switch_codex_on(&context)) {
                        Some(Err(why)) => Line::Wrong(format!("left alone: {why}")),
                        _ => connect_one(&context, &mut state, agent),
                    }
                };
                match line {
                    Line::Quiet(text) => {
                        if pending.contains(&agent) && find_program_in(&dirs, agent).is_some() {
                            println!("{}: {text}", agent.id());
                            pending.retain(|other| *other != agent);
                        }
                        quiet_lines.push(format!("{}: {text}", agent.id()));
                    }
                    Line::Said(text) => {
                        println!("{}: {text}", agent.id());
                        pending.retain(|other| *other != agent);
                    }
                    Line::Wrong(text) => {
                        failed = true;
                        let line = format!("{}: {text}", agent.id());
                        if !told.contains(&line) {
                            eprintln!("{line}");
                            told.push(line);
                        }
                    }
                    Line::Failed(text) => failures.push((agent, text)),
                }
            }
            if fingerprint(&context) != before {
                continue;
            }
            // A burst of changes (2,000 files written to /usr/bin) starts this
            // once and not once each: when a folder changed just now, wait a
            // moment after the work, not before it, and go over the programs
            // again when something came meanwhile. A login does not wait.
            if !asked.list && !asked.remove && recently_modified(&before) {
                std::thread::sleep(Duration::from_millis(300));
                if fingerprint(&context) != before {
                    continue;
                }
            }
            break;
        }
        if !asked.quiet {
            for line in &quiet_lines {
                println!("{line}");
            }
        }
        if !asked.list {
            state.write()?;
        }
        drop(lock);

        for (agent, _) in &failures {
            // One that appeared meanwhile gets all its tries too.
            if !failed_before.contains(agent) {
                failed_before.push(*agent);
                tries = 0;
            }
            if !pending.contains(agent) {
                pending.push(*agent);
            }
        }
        let pause = pauses.get(tries).copied();
        for (agent, why) in &failures {
            match pause {
                Some(seconds) => eprintln!("{}: {why} (trying again in {seconds} s)", agent.id()),
                None => eprintln!("{}: {why} (run `recmcp connect` to try again)", agent.id()),
            }
        }
        match pause {
            Some(seconds) if !pending.is_empty() => {
                std::thread::sleep(Duration::from_secs(seconds));
                tries += 1;
            }
            _ => {
                if failed || !failures.is_empty() {
                    std::process::exit(1);
                }
                return Ok(());
            }
        }
    }
}

/// The folders where programs appear, as they are now: their change times and
/// where the links in them lead.
fn fingerprint(
    context: &Account,
) -> Vec<(PathBuf, Option<std::time::SystemTime>, Option<PathBuf>)> {
    let mut paths = search_dirs(&context.home);
    // The folders that hold Recipe's `profile` link, which each change replaces.
    for dir in paths.clone() {
        if let Some(root) = dir.parent().and_then(Path::parent) {
            if root.ends_with("recipe") {
                paths.push(root.to_path_buf());
            }
        }
    }
    paths
        .into_iter()
        .map(|path| {
            let time = std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok();
            let target = std::fs::canonicalize(&path).ok();
            (path, time, target)
        })
        .collect()
}

/// What a pass says about one program.
enum Line {
    /// Nothing happened, nothing is wrong: said unless `--quiet`.
    Quiet(String),
    /// Something was changed.
    Said(String),
    /// Something is wrong, and nothing was changed.
    Wrong(String),
    /// A program's own command failed: worth another try.
    Failed(String),
}

/// Why something could not be done: the program's own command failed, or
/// something that another try does not change, as a settings file that is wrong.
enum Why {
    Command(String),
    File(String),
}

impl From<String> for Why {
    fn from(text: String) -> Why {
        Why::File(text)
    }
}

impl From<&str> for Why {
    fn from(text: &str) -> Why {
        Why::File(text.to_string())
    }
}

impl From<Why> for String {
    fn from(why: Why) -> String {
        match why {
            Why::Command(text) | Why::File(text) => text,
        }
    }
}

struct Account {
    /// The name of the server in their settings.
    name: String,
    /// This program, as it is started.
    program: PathBuf,
    home: PathBuf,
}

fn home() -> anyhow::Result<PathBuf> {
    match std::env::var_os("HOME") {
        Some(home) if Path::new(&home).is_absolute() => Ok(PathBuf::from(home)),
        _ => anyhow::bail!("HOME is not set to a folder, so there is no account to connect."),
    }
}

/// The name of the server in their settings: `levitate`, `ember` or `acorn`
/// (the `ID` of /etc/os-release without its `os`), so that it does not change
/// with the host name that the person gives their computer, and the one the
/// system's own Codex file carries. Elsewhere the host name, as [`crate::mcp::system`]
/// has it. The agent programs make it part of the names of the tools, so it is
/// letters, digits, `-` and `_` only.
fn server_name() -> String {
    let from_release = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("ID="))
                .map(|id| id.trim().trim_matches('"').to_ascii_lowercase())
        })
        .and_then(|id| match id.as_str() {
            "levitateos" => Some("levitate"),
            "emberos" => Some("ember"),
            "acornos" => Some("acorn"),
            _ => None,
        });
    if let Some(name) = from_release {
        return name.to_string();
    }
    let name: String = crate::mcp::system()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if name.is_empty() || name == "this-system" {
        "recmcp".to_string()
    } else {
        name
    }
}

// ---------------------------------------------------------------- the memory

/// What was connected here, and what the person took out. The state folder of
/// the account, `~/.local/state/recmcp/connect.json`.
#[derive(Default)]
struct State {
    connected: Vec<String>,
    removed: Vec<String>,
}

fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state")
        });
    base.join("recmcp")
}

impl State {
    fn file() -> PathBuf {
        state_dir().join("connect.json")
    }

    fn read() -> anyhow::Result<State> {
        let path = State::file();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(State::default())
            }
            Err(error) => anyhow::bail!("could not read {}: {error}", path.display()),
        };
        // Not guessed: a memory that cannot be read would put back what was taken out.
        let value: serde_json::Value = serde_json::from_str(&text).map_err(|error| {
            anyhow::anyhow!(
                "{} cannot be read ({error}). Nothing was changed; take the file away to start the memory again.",
                path.display()
            )
        })?;
        let list = |key: &str| -> Vec<String> {
            value[key]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        Ok(State {
            connected: list("connected"),
            removed: list("removed"),
        })
    }

    fn write(&self) -> anyhow::Result<()> {
        let path = State::file();
        let text = serde_json::to_string_pretty(&serde_json::json!({
            "connected": self.connected,
            "removed": self.removed,
        }))? + "\n";
        if std::fs::read_to_string(&path).ok().as_deref() == Some(text.as_str()) {
            return Ok(());
        }
        make_dirs(path.parent().expect("a file has a folder"))?;
        edit_file(&path, |_| Ok(Some(text.clone()))).map_err(anyhow::Error::msg)
    }

    fn mark_connected(&mut self, agent: Agent) {
        if !self.connected.iter().any(|id| id == agent.id()) {
            self.connected.push(agent.id().to_string());
        }
    }

    fn mark_removed(&mut self, agent: Agent) {
        self.connected.retain(|id| id != agent.id());
        if !self.removed.iter().any(|id| id == agent.id()) {
            self.removed.push(agent.id().to_string());
        }
    }
}

fn make_dirs(dir: &Path) -> anyhow::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .with_context(|| format!("could not make {}", dir.display()))
}

/// Held until the end of the run.
fn lock() -> anyhow::Result<std::fs::File> {
    let dir = state_dir();
    make_dirs(&dir)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(dir.join("connect.lock"))
        .context("could not open the lock of this run")?;
    use std::os::fd::AsRawFd;
    let end = Instant::now() + LOCK_PATIENCE;
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(file);
        }
        if Instant::now() > end {
            anyhow::bail!("another recmcp connect is still running");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ------------------------------------------------------------- one program

fn connect_one(context: &Account, state: &mut State, agent: Agent) -> Line {
    let Some(binary) = find_program(context, agent) else {
        return Line::Quiet("not installed".into());
    };
    if agent == Agent::Opencode {
        match opencode_update_shape(context, &binary) {
            Ok(()) => {}
            Err(Why::Command(why)) => return Line::Failed(format!("left alone: {why}")),
            Err(Why::File(why)) => return Line::Wrong(format!("left alone: {why}")),
        }
    }
    match read(context, agent, &binary) {
        Err(why) => Line::Wrong(format!("left alone: {why}")),
        Ok(Entry::There { off, by_system }) => {
            // Put there by the person, or by the system's image: either way it is connected.
            state.removed.retain(|id| id != agent.id());
            if !by_system {
                state.mark_connected(agent);
            }
            Line::Quiet(if off {
                "there, and switched off by you".into()
            } else {
                "connected".into()
            })
        }
        Ok(entry @ (Entry::Absent | Entry::NoFile)) => {
            if state.removed.iter().any(|id| id == agent.id()) {
                return Line::Quiet(format!(
                    "you took it out, so it stays out (`recmcp connect --again {}` puts it back)",
                    agent.id()
                ));
            }
            if matches!(entry, Entry::NoFile) {
                // The whole file is gone, a fresh start: nothing was taken out.
                state.connected.retain(|id| id != agent.id());
            }
            if state.connected.iter().any(|id| id == agent.id()) {
                // It was here and is gone from a file that is still there: the person took it out.
                state.mark_removed(agent);
                return Line::Quiet("you took it out, so it stays out".into());
            }
            match add(context, agent, &binary) {
                Ok(()) => {
                    state.mark_connected(agent);
                    Line::Said(format!("connected as `{}`", context.name))
                }
                Err(Why::Command(why)) => Line::Failed(format!("not connected: {why}")),
                Err(Why::File(why)) => Line::Wrong(format!("not connected: {why}")),
            }
        }
    }
}

/// For `--again`: take out the table that `--remove` writes, which only
/// switches the system's entry off. A table that says more stays.
fn switch_codex_on(context: &Account) -> Result<(), String> {
    let name = context.name.as_str();
    let ours = |text: &str| -> Option<toml::Table> {
        let parsed = text.parse::<toml::Table>().ok()?;
        parsed.get("mcp_servers")?.as_table()?.get(name)?.as_table().cloned()
    };
    let system = std::fs::read_to_string(CODEX_SYSTEM_FILE).ok();
    if system.as_deref().and_then(ours).is_none() {
        return Ok(());
    }
    // By hand: `codex mcp remove` does not read a table without a command.
    edit_file(&codex_file(context), |old| {
        let Some(old) = old else { return Ok(None) };
        let only_off = ours(old).is_some_and(|table| {
            table.len() == 1
                && table.get("enabled").and_then(toml::Value::as_bool) == Some(false)
        });
        if !only_off {
            return Ok(None);
        }
        let written = format!("[mcp_servers.{name}]\nenabled = false\n");
        Ok(Some(old.replacen(&written, "", 1)))
    })
}

fn remove_one(context: &Account, state: &mut State, agent: Agent) -> Line {
    let Some(binary) = find_program(context, agent) else {
        // Not there now; it will not be connected when it comes.
        state.mark_removed(agent);
        return Line::Quiet("not installed; it will not be connected".into());
    };
    match read(context, agent, &binary) {
        Err(why) => Line::Wrong(format!("left alone: {why}")),
        Ok(entry) => {
            let result = match entry {
                Entry::Absent | Entry::NoFile => Ok(()),
                Entry::There { by_system, .. } => take_out(context, agent, &binary, by_system),
            };
            match result {
                Ok(()) => {
                    state.mark_removed(agent);
                    Line::Said("taken out; it will not be connected again by itself".into())
                }
                Err(why) => Line::Wrong(format!("not taken out: {why}")),
            }
        }
    }
}

fn list_one(context: &Account, state: &State, agent: Agent) -> Line {
    let Some(binary) = find_program(context, agent) else {
        return Line::Quiet("not installed".into());
    };
    let said = match read(context, agent, &binary) {
        Err(why) => return Line::Wrong(format!("wrong: {why}")),
        Ok(Entry::There { off: true, .. }) => "switched off by you in its settings".to_string(),
        Ok(Entry::There {
            by_system: true, ..
        }) => {
            format!("connected, by the system's own file ({CODEX_SYSTEM_FILE})")
        }
        Ok(Entry::There { .. }) => "connected".to_string(),
        Ok(Entry::NoFile) => {
            if state.removed.iter().any(|id| id == agent.id()) {
                "switched off by you (`recmcp connect --again` puts it back)".to_string()
            } else {
                "not connected (its settings file is missing; `recmcp connect` puts it back)".to_string()
            }
        }
        Ok(Entry::Absent) => {
            if state.removed.iter().any(|id| id == agent.id()) {
                "switched off by you (`recmcp connect --again` puts it back)".to_string()
            } else if state.connected.iter().any(|id| id == agent.id()) {
                "taken out by you (it stays out)".to_string()
            } else {
                "not connected yet (`recmcp connect` does it)".to_string()
            }
        }
    };
    Line::Quiet(said)
}

// -------------------------------------------------------- finding a program

/// Where agent programs put themselves, beside `PATH`: a unit of systemd has
/// the short one only.
fn find_program(context: &Account, agent: Agent) -> Option<PathBuf> {
    let dirs = search_dirs(&context.home);
    find_program_in(&dirs, agent)
}

fn find_program_in(dirs: &[PathBuf], agent: Agent) -> Option<PathBuf> {
    dirs.iter()
        .flat_map(|dir| agent.binaries().iter().map(move |name| dir.join(name)))
        .find(|path| {
            std::fs::metadata(path)
                .map(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        })
}

/// Whether one of the folders of a [`fingerprint`] changed within the last two
/// seconds (or says it changes later than now: the clock was set back).
fn recently_modified(
    folders: &[(PathBuf, Option<std::time::SystemTime>, Option<PathBuf>)],
) -> bool {
    let now = std::time::SystemTime::now();
    folders.iter().any(|(_, time, _)| {
        time.is_some_and(|time| {
            now.duration_since(time)
                .map_or(true, |age| age < Duration::from_secs(2))
        })
    })
}

/// The folders to look in, and the `PATH` the programs started here get:
/// Recipe's, in the order the login profile puts them (the account's own, the
/// computer's, the system's; see Recipe's data/profile.sh), then the makers'
/// own, then the ones in `PATH`, then the system's. A unit of systemd has the
/// short `PATH` only, and a launcher that Recipe installed needs the rest.
fn search_dirs(home: &Path) -> Vec<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| home.join(".local/share"));
    let mut dirs = vec![
        data.join("recipe/profile/bin"),
        PathBuf::from("/var/lib/recipe/profile/bin"),
        PathBuf::from("/usr/lib/recipe/profile/bin"),
    ];
    for extra in [
        ".local/bin",
        ".opencode/bin",
        ".bun/bin",
        ".cargo/bin",
        ".npm-global/bin",
        ".pi/bin",
    ] {
        dirs.push(home.join(extra));
    }
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path));
    }
    for extra in ["/usr/local/bin", "/usr/bin", "/bin"] {
        dirs.push(PathBuf::from(extra));
    }
    let mut seen = Vec::new();
    dirs.retain(|dir| {
        let new = dir.is_absolute() && !seen.contains(dir);
        seen.push(dir.clone());
        new
    });
    dirs
}

// ------------------------------------------------------------ the settings

fn config_home(context: &Account) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .unwrap_or_else(|| context.home.join(".config"))
}

fn claude_file(context: &Account) -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from) {
        Some(dir) if dir.is_absolute() => dir.join(".claude.json"),
        _ => context.home.join(".claude.json"),
    }
}

fn codex_file(context: &Account) -> PathBuf {
    match std::env::var_os("CODEX_HOME").map(PathBuf::from) {
        Some(dir) if dir.is_absolute() => dir.join("config.toml"),
        _ => context.home.join(".codex/config.toml"),
    }
}

fn pi_file(context: &Account) -> PathBuf {
    match std::env::var_os("PI_CODING_AGENT_DIR").map(PathBuf::from) {
        Some(dir) if dir.is_absolute() => dir.join("mcp.json"),
        _ => context.home.join(".pi/agent/mcp.json"),
    }
}

fn muse_file(context: &Account) -> PathBuf {
    config_home(context).join("muse/settings.json")
}

/// OpenCode's file: the one that is there (`.jsonc` first), else the one to make.
fn opencode_file(context: &Account) -> PathBuf {
    let dir = config_home(context).join("opencode");
    let jsonc = dir.join("opencode.jsonc");
    let json = dir.join("opencode.json");
    if jsonc.symlink_metadata().is_ok() {
        jsonc
    } else {
        json
    }
}

/// The text of a file: None when it is not there; an error when it cannot be used.
fn read_text(path: &Path) -> Result<Option<String>, String> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // A link that leads nowhere is not "no file".
            if path.symlink_metadata().is_ok() {
                return Err(format!("{} is a link that leads nowhere", path.display()));
            }
            return Ok(None);
        }
        Err(error) => return Err(format!("{} cannot be read ({error})", path.display())),
    };
    if !meta.is_file() || meta.len() > LARGEST {
        return Err(format!("{} is not a settings file", path.display()));
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|mut file| file.read_to_string(&mut text))
        .map_err(|error| format!("{} cannot be read ({error})", path.display()))?;
    Ok(Some(text))
}

fn json_document(path: &Path) -> Result<Option<Document>, String> {
    match read_text(path)? {
        None => Ok(None),
        Some(text) if text.trim().is_empty() => Ok(None),
        Some(text) => Document::parse(&text).map(Some).map_err(|why| {
            format!(
                "{} is not a settings file this can read ({why})",
                path.display()
            )
        }),
    }
}

fn read(context: &Account, agent: Agent, _binary: &Path) -> Result<Entry, String> {
    let name = context.name.as_str();
    match agent {
        Agent::Claude => {
            let Some(document) = json_document(&claude_file(context))? else {
                return Ok(Entry::NoFile);
            };
            if document.get(&["mcpServers", name]).is_none() {
                return Ok(Entry::Absent);
            }
            // The person switches a server off per folder: `disabledMcpServers`.
            let mut off = false;
            if let Some(json::Value {
                kind: json::Kind::Object(projects),
                ..
            }) = document.get(&["projects"])
            {
                off = projects.iter().any(|project| {
                    match &project.value.kind {
                        json::Kind::Object(members) => members.iter().any(|member| {
                            member.key == "disabledMcpServers"
                                && matches!(&member.value.kind, json::Kind::Array(items)
                                    if items.iter().any(|item| matches!(&item.kind, json::Kind::Scalar(text) if text == name)))
                        }),
                        _ => false,
                    }
                });
            }
            Ok(Entry::There {
                off,
                by_system: false,
            })
        }
        Agent::Codex => {
            let user = match read_text(&codex_file(context))? {
                None => None,
                Some(text) => Some(text.parse::<toml::Table>().map_err(|error| {
                    format!(
                        "{} is not a settings file this can read ({})",
                        codex_file(context).display(),
                        error.message()
                    )
                })?),
            };
            let table = |parsed: &toml::Table| -> Option<toml::Table> {
                parsed
                    .get("mcp_servers")?
                    .as_table()?
                    .get(name)?
                    .as_table()
                    .cloned()
            };
            let ours = user.as_ref().and_then(table);
            let system = std::fs::read_to_string(CODEX_SYSTEM_FILE)
                .ok()
                .and_then(|text| text.parse::<toml::Table>().ok())
                .and_then(|parsed| table(&parsed));
            let enabled = |table: &Option<toml::Table>| {
                table
                    .as_ref()
                    .and_then(|table| table.get("enabled"))
                    .and_then(toml::Value::as_bool)
            };
            match (ours, system) {
                (None, None) if user.is_none() => Ok(Entry::NoFile),
                (None, None) => Ok(Entry::Absent),
                (None, Some(system)) => Ok(Entry::There {
                    off: enabled(&Some(system)) == Some(false),
                    by_system: true,
                }),
                (Some(ours), system) => {
                    let off = enabled(&Some(ours.clone())) == Some(false)
                        || (enabled(&Some(ours)).is_none() && enabled(&system) == Some(false));
                    Ok(Entry::There {
                        off,
                        by_system: false,
                    })
                }
            }
        }
        Agent::Opencode => {
            let dir = config_home(context).join("opencode");
            let mut entry = Entry::NoFile;
            for file in ["opencode.jsonc", "opencode.json"] {
                let Some(document) = json_document(&dir.join(file))? else {
                    continue;
                };
                if matches!(entry, Entry::NoFile) {
                    entry = Entry::Absent;
                }
                for path in [&["mcp", name][..], &["mcp", "servers", name][..]] {
                    // `mcp.servers` is the table of the new shape, not a server of that name.
                    if path.len() == 2 && name == "servers" {
                        continue;
                    }
                    if document.get(path).is_some() {
                        let off = document.scalar(&[path, &["disabled"]].concat()) == Some("true")
                            || document.scalar(&[path, &["enabled"]].concat()) == Some("false");
                        entry = Entry::There {
                            off,
                            by_system: false,
                        };
                    }
                }
            }
            Ok(entry)
        }
        Agent::Pi | Agent::Muse => {
            let file = if agent == Agent::Pi {
                pi_file(context)
            } else {
                muse_file(context)
            };
            let Some(document) = json_document(&file)? else {
                return Ok(Entry::NoFile);
            };
            let path = ["mcpServers", name];
            if document.get(&path).is_none() {
                return Ok(Entry::Absent);
            }
            Ok(Entry::There {
                off: document.scalar(&["mcpServers", name, "enabled"]) == Some("false"),
                by_system: false,
            })
        }
        _ => {
            let plain = agent.plain().expect("the others are above");
            let Some(document) = json_document(&plain.path(context))? else {
                return Ok(Entry::NoFile);
            };
            if document.get(&[plain.table, name]).is_none() {
                return Ok(Entry::Absent);
            }
            Ok(Entry::There {
                off: document.scalar(&[plain.table, name, "enabled"]) == Some("false")
                    || document.scalar(&[plain.table, name, "disabled"]) == Some("true"),
                by_system: false,
            })
        }
    }
}

fn add(context: &Account, agent: Agent, binary: &Path) -> Result<(), Why> {
    let name = context.name.as_str();
    let server = context
        .program
        .to_str()
        .ok_or("this program's path is not text")?;
    match agent {
        Agent::Claude => run_claude(
            binary,
            &["mcp", "add", "--scope", "user", name, "--", server],
        ),
        Agent::Codex => run_program(binary, &["mcp", "add", name, "--", server]),
        Agent::Muse => {
            // Its own command starts the program, which may be fetching an update
            // for minutes when it is new. Its file is plain JSON; `required` is
            // false when it is not said.
            let entry = serde_json::json!({ "command": server, "type": "stdio" });
            edit_file(&muse_file(context), |old| {
                let base = old
                    .filter(|text| !text.trim().is_empty())
                    .unwrap_or("{\n  \"schema_version\": 1\n}\n");
                Document::parse(base)?
                    .with_member(&["mcpServers", name], &entry)
                    .map(Some)
            })?;
            Ok(())
        }
        Agent::Pi => {
            // Its command cannot say `exposure`, and the default hides the tools from the model.
            let entry = serde_json::json!({ "command": server, "exposure": "direct" });
            edit_file(&pi_file(context), |old| {
                let base = old.filter(|text| !text.trim().is_empty()).unwrap_or("{}\n");
                Document::parse(base)?
                    .with_member(&["mcpServers", name], &entry)
                    .map(Some)
            })?;
            Ok(())
        }
        Agent::Opencode => {
            let version = opencode_major(binary)?;
            let entry = serde_json::json!({ "type": "local", "command": [server] });
            let path: Vec<&str> = if version >= 2 {
                vec!["mcp", "servers", name]
            } else {
                vec!["mcp", name]
            };
            edit_file(&opencode_file(context), |old| {
                let base = old.filter(|text| !text.trim().is_empty()).unwrap_or("{}\n");
                Document::parse(base)?.with_member(&path, &entry).map(Some)
            })?;
            Ok(())
        }
        _ => {
            let plain = agent.plain().expect("the others are above");
            let entry = plain.shape.entry(server);
            edit_file(&plain.path(context), |old| {
                let base = old.filter(|text| !text.trim().is_empty()).unwrap_or("{}\n");
                Document::parse(base)?
                    .with_member(&[plain.table, name], &entry)
                    .map(Some)
            })?;
            Ok(())
        }
    }
}

/// Take the entry out, in the way the program has, else by hand.
fn take_out(context: &Account, agent: Agent, binary: &Path, by_system: bool) -> Result<(), String> {
    let name = context.name.as_str();
    match agent {
        Agent::Claude => Ok(run_claude(
            binary,
            &["mcp", "remove", "--scope", "user", name],
        )?),
        Agent::Codex => {
            // Taking the person's own table out lets the system's file show through;
            // the system's file is not the account's to change, so it is switched off.
            let system_has = by_system
                || std::fs::read_to_string(CODEX_SYSTEM_FILE)
                    .map(|text| text.contains(&format!("[mcp_servers.{name}]")))
                    .unwrap_or(false);
            if !by_system {
                run_program(binary, &["mcp", "remove", name])?;
            }
            if system_has {
                edit_file(&codex_file(context), |old| {
                    let mut text = old.unwrap_or("").to_string();
                    if !text.is_empty() && !text.ends_with('\n') {
                        text.push('\n');
                    }
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&format!("[mcp_servers.{name}]\nenabled = false\n"));
                    text.parse::<toml::Table>().map_err(|error| {
                        format!("the change would break the file: {}", error.message())
                    })?;
                    Ok(Some(text))
                })?;
            }
            Ok(())
        }
        Agent::Pi | Agent::Muse | Agent::Opencode => {
            let (file, paths): (PathBuf, Vec<Vec<&str>>) = if agent == Agent::Pi {
                (pi_file(context), vec![vec!["mcpServers", name]])
            } else if agent == Agent::Muse {
                (muse_file(context), vec![vec!["mcpServers", name]])
            } else {
                (
                    opencode_file(context),
                    vec![vec!["mcp", name], vec!["mcp", "servers", name]],
                )
            };
            // OpenCode's two files, where both are there.
            let mut files = vec![file.clone()];
            if agent == Agent::Opencode {
                let dir = file.parent().expect("a file has a folder");
                files = vec![dir.join("opencode.jsonc"), dir.join("opencode.json")];
            }
            for file in files {
                if matches!(read_text(&file), Ok(None)) {
                    continue;
                }
                edit_file(&file, |old| {
                    let Some(old) = old else { return Ok(None) };
                    let mut text = old.to_string();
                    for path in &paths {
                        if path.len() == 2 && path[1] == "servers" {
                            continue;
                        }
                        let document = Document::parse(&text)?;
                        if let Some(without) = document.without_member(path)? {
                            text = without;
                        }
                    }
                    Ok(if text == old { None } else { Some(text) })
                })?;
            }
            Ok(())
        }
        _ => {
            let plain = agent.plain().expect("the others are above");
            edit_file(&plain.path(context), |old| match old {
                Some(old) => Document::parse(old)?.without_member(&[plain.table, name]),
                None => Ok(None),
            })
        }
    }
}

/// OpenCode 2 reads `mcp.servers.<name>` and OpenCode 1 `mcp.<name>`, and a
/// program that was connected under 1 and then upgraded finds its entry in the
/// old place, where 2 does not look: move it, with its switch.
fn opencode_update_shape(context: &Account, binary: &Path) -> Result<(), Why> {
    let name = context.name.as_str();
    if name == "servers" {
        return Ok(());
    }
    let dir = config_home(context).join("opencode");
    for file in ["opencode.jsonc", "opencode.json"] {
        let path = dir.join(file);
        let Some(document) = json_document(&path)? else {
            continue;
        };
        let old = document.get(&["mcp", name]);
        if !matches!(old.map(|value| &value.kind), Some(json::Kind::Object(_))) {
            continue;
        }
        // Only an entry of this program: the person's own is theirs.
        let server = context
            .program
            .to_str()
            .ok_or("this program's path is not text")?;
        let ours = matches!(
            document.get(&["mcp", name, "command"]).map(|value| &value.kind),
            Some(json::Kind::Array(items)) if items.len() == 1
                && matches!(&items[0].kind, json::Kind::Scalar(text) if text == server)
        );
        if !ours || opencode_major(binary)? < 2 {
            continue;
        }
        let off = document.scalar(&["mcp", name, "enabled"]) == Some("false")
            || document.scalar(&["mcp", name, "disabled"]) == Some("true");
        let mut entry = serde_json::json!({ "type": "local", "command": [server] });
        if off {
            entry["disabled"] = serde_json::Value::Bool(true);
        }
        edit_file(&path, |old| {
            let Some(old) = old else { return Ok(None) };
            let document = Document::parse(old)?;
            let Some(without) = document.without_member(&["mcp", name])? else {
                return Ok(None);
            };
            let document = Document::parse(&without)?;
            if document.get(&["mcp", "servers", name]).is_some() {
                return Ok(Some(without));
            }
            document
                .with_member(&["mcp", "servers", name], &entry)
                .map(Some)
        })?;
    }
    Ok(())
}

/// The first number of `opencode --version`.
fn opencode_major(binary: &Path) -> Result<u32, Why> {
    let text = capture(binary, &["--version"])?;
    // "1.19.6", "v2.6.0" or "opencode v2.6.0".
    text.split_whitespace()
        .map(|word| word.trim_start_matches('v'))
        .find(|word| word.starts_with(|c: char| c.is_ascii_digit()))
        .and_then(|word| word.split('.').next())
        .and_then(|major| major.parse().ok())
        .ok_or_else(|| {
            Why::Command(format!(
                "could not tell the version of OpenCode from `{}`",
                text.trim()
            ))
        })
}

// ----------------------------------------------------- starting a program

/// Run a program's own command; an error is its first line of complaint.
fn run_program(binary: &Path, args: &[&str]) -> Result<(), Why> {
    capture(binary, args).map(|_| ())
}

fn run_claude(binary: &Path, args: &[&str]) -> Result<(), Why> {
    run(binary, args, &[CLAUDE_LOCK_WAIT], CLAUDE_PATIENCE)
        .map(|_| ())
        .map_err(Why::Command)
}

fn capture(binary: &Path, args: &[&str]) -> Result<String, Why> {
    run(binary, args, &[], PATIENCE).map_err(Why::Command)
}

fn run(
    binary: &Path,
    args: &[&str],
    variables: &[(&str, &str)],
    patience: Duration,
) -> Result<String, String> {
    let home = home().map_err(|error| error.to_string())?;
    let path = std::env::join_paths(search_dirs(&home)).map_err(|error| error.to_string())?;
    let mut child = Command::new(binary)
        .args(args)
        .env("PATH", path)
        .envs(variables.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not start {} ({error})", binary.display()))?;
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let out = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = (&mut stdout).take(64 * 1024).read_to_string(&mut text);
        text
    });
    let err = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = (&mut stderr).take(64 * 1024).read_to_string(&mut text);
        text
    });
    let end = Instant::now() + patience;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "`{} {}` did not end in {} seconds",
                    binary.display(),
                    args.join(" "),
                    patience.as_secs()
                ));
            }
            Err(error) => return Err(format!("could not wait for {} ({error})", binary.display())),
        }
    };
    let out = out.join().unwrap_or_default();
    let err = err.join().unwrap_or_default();
    if status.success() {
        Ok(out)
    } else {
        let why = err
            .lines()
            .chain(out.lines())
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("no reason given");
        Err(format!(
            "`{} {}` failed: {why}",
            binary.display(),
            args.join(" ")
        ))
    }
}

// ------------------------------------------------------------ writing a file

/// Change a file whole or not at all. `change` gets the text that is there
/// (None when there is no file) and returns the new text, or None to leave the
/// file alone. The file is read again right before it is replaced: when it
/// changed meanwhile (the program writes it too), the change is made anew.
fn edit_file(
    path: &Path,
    change: impl Fn(Option<&str>) -> Result<Option<String>, String>,
) -> Result<(), String> {
    for _ in 0..5 {
        let old = read_text(path)?;
        let Some(new) = change(old.as_deref())? else {
            return Ok(());
        };
        if old.as_deref() == Some(new.as_str()) {
            return Ok(());
        }
        match replace(path, old.as_deref(), &new) {
            Ok(()) => return Ok(()),
            Err(Replace::Changed) => std::thread::sleep(Duration::from_millis(200)),
            Err(Replace::Failed(why)) => return Err(why),
        }
    }
    Err(format!(
        "{} kept changing while this tried to write it; nothing was changed",
        path.display()
    ))
}

enum Replace {
    Changed,
    Failed(String),
}

fn replace(path: &Path, old: Option<&str>, new: &str) -> Result<(), Replace> {
    let failed = |what: &str, error: std::io::Error| {
        Replace::Failed(format!(
            "{} could not be written: {what} ({error})",
            path.display()
        ))
    };
    // Through a link to its file, which must be the account's own and in a
    // folder nobody else may write to.
    let target = match path.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => {
            let target =
                std::fs::canonicalize(path).map_err(|e| failed("the link leads nowhere", e))?;
            let meta = std::fs::metadata(&target).map_err(|e| failed("its target", e))?;
            if !meta.is_file() || meta.uid() != crate::account::euid() {
                return Err(Replace::Failed(format!(
                    "{} is a link to {}, which is not a file of this account",
                    path.display(),
                    target.display()
                )));
            }
            target
        }
        _ => path.to_path_buf(),
    };
    let folder = target
        .parent()
        .ok_or_else(|| Replace::Failed("no folder".into()))?;
    if old.is_none() {
        make_dirs(folder).map_err(|error| Replace::Failed(error.to_string()))?;
    }
    let folder_meta = std::fs::metadata(folder).map_err(|e| failed("its folder", e))?;
    if folder_meta.permissions().mode() & 0o002 != 0
        && folder_meta.permissions().mode() & 0o1000 == 0
    {
        return Err(Replace::Failed(format!(
            "{} is in a folder that everyone may write to",
            target.display()
        )));
    }
    let mode = match std::fs::metadata(&target) {
        Ok(meta) => meta.permissions().mode() & 0o7777,
        Err(_) => 0o600,
    };
    let temporary = folder.join(format!(
        ".{}.recmcp-{}",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("settings"),
        std::process::id()
    ));
    let write = || -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temporary)?;
        file.write_all(new.as_bytes())?;
        // The mode as it was, whatever the umask said.
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        file.sync_all()
    };
    if let Err(error) = write() {
        let _ = std::fs::remove_file(&temporary);
        return Err(failed("the new file", error));
    }
    // Still what was read?
    let now = match read_text(&target) {
        Ok(now) => now,
        Err(why) => {
            let _ = std::fs::remove_file(&temporary);
            return Err(Replace::Failed(why));
        }
    };
    if now.as_deref() != old {
        let _ = std::fs::remove_file(&temporary);
        return Err(Replace::Changed);
    }
    let done = if old.is_none() {
        // Never over a file that appeared meanwhile.
        std::fs::hard_link(&temporary, &target).and_then(|()| std::fs::remove_file(&temporary))
    } else {
        std::fs::rename(&temporary, &target)
    };
    match done {
        Ok(()) => Ok(()),
        Err(error) if old.is_none() && error.kind() == std::io::ErrorKind::AlreadyExists => {
            let _ = std::fs::remove_file(&temporary);
            Err(Replace::Changed)
        }
        Err(error) => {
            let _ = std::fs::remove_file(&temporary);
            Err(failed("the replacement", error))
        }
    }
}
