//! Messages to the person, away from the chat: `recmcp messages`, which the
//! person sets up, and what `tell_person` sends, which a container does not have.
//!
//! What is set up for an account is one file of root's,
//! `/var/lib/recmcp/messages/UID.json`, that the account may read and not
//! write: a program of the account cannot send the messages elsewhere or turn
//! them off. It can read the topic, though, and the topic is all that anybody
//! needs to read the messages or to send one. So no answer of a tool says it.
//!
//! `recmcp tell` sends a message the same way, for recagent: its "started" and
//! "ended" do not go through the agent, which can so not leave them out.
//!
//! The one channel so far is ntfy. curl sends, and gets the topic and the text
//! on its standard input, where no list of processes shows them.

use crate::account;
use crate::host;
use crate::rights::{account_of, as_root, note, root_alone, who_used, write_whole, User};
use crate::{clean, mcp, ops, qr};
use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::fs::{self, OpenOptions};
use std::io::{self, IsTerminal, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const FOLDER: &str = "/var/lib/recmcp/messages";
const SCHEMA: u32 = 1;
/// What is set up is far shorter.
const LONGEST_FILE: u64 = 4096;
/// How long `tell_person` waits for the server.
const PATIENCE: Duration = Duration::from_secs(20);
/// How long all of `recmcp tell` may take, and how much of it is left to curl
/// to give up by itself before it is killed.
const TELL_WITHIN: Duration = Duration::from_secs(15);
const PUBLIC: &str = "https://ntfy.sh";
/// The longest message, in characters. ntfy makes a file of one over 4 KiB.
pub(crate) const LONGEST: usize = 1000;
/// The way to messages, for a refusal.
fn way_on() -> String {
    format!(
        "The person can set them up in a terminal: `{}`.",
        crate::rights::this_as_admin("messages ntfy")
    )
}

/// What `--account` says of itself.
fn account_help() -> String {
    format!(
        "The account, when it is not the one that used {}",
        host::admin().name()
    )
}

/// `UID.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Channel {
    schema_version: u32,
    uid: u32,
    name: String,
    /// `https://HOST` or `http://HOST`, with a port or without.
    server: String,
    topic: String,
}

/// What `recmcp messages` is told.
#[derive(Debug, clap::Args)]
pub struct Asked {
    /// Where messages go from now on. Without it: say whether they are set up.
    #[command(subcommand)]
    to: Option<To>,
}

#[derive(Debug, clap::Subcommand)]
enum To {
    /// To the ntfy app on a phone. Set up already: show it and send a test message again.
    Ntfy {
        /// A server of your own instead of the public one.
        #[arg(long, value_name = "ADDRESS", value_parser = server)]
        server: Option<String>,

        /// A new topic. The old one gets no messages any more.
        #[arg(long)]
        new: bool,

        #[arg(long, value_name = "NAME", help = account_help())]
        account: Option<String>,
    },
    /// Nowhere any more.
    Off {
        #[arg(long, value_name = "NAME", help = account_help())]
        account: Option<String>,
    },
}

/// An address as it is kept: a scheme, a host and perhaps a port.
fn server(text: &str) -> Result<String, String> {
    let wrong = || "give an address without a path, as https://ntfy.example.org".to_string();
    let text = text.strip_suffix('/').unwrap_or(text).to_ascii_lowercase();
    let host = text
        .strip_prefix("https://")
        .or_else(|| text.strip_prefix("http://"))
        .ok_or_else(wrong)?;
    let (name, port) = match host.split_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    let named = !name.is_empty()
        && name.len() <= 253
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte));
    if !named || port.is_some_and(|port| !port.parse::<u16>().is_ok_and(|port| port > 0)) {
        return Err(wrong());
    }
    Ok(text)
}

fn file(uid: u32) -> PathBuf {
    Path::new(FOLDER).join(format!("{uid}.json"))
}

/// What is set up for an account. None when nothing is; an error says what is
/// wrong with it.
fn find(uid: u32) -> Result<Option<Channel>, String> {
    let path = file(uid);
    let shown = path.display();
    root_alone(Path::new(FOLDER))?;
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY)
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{shown} cannot be opened ({error})")),
    };
    let about = file
        .metadata()
        .map_err(|error| format!("{shown} cannot be read ({error})"))?;
    if !about.is_file() || about.uid() != 0 || about.mode() & 0o022 != 0 {
        return Err(format!("{shown} is not a file that only root can write"));
    }
    let mut text = String::new();
    file.take(LONGEST_FILE)
        .read_to_string(&mut text)
        .map_err(|error| format!("{shown} cannot be read ({error})"))?;
    // Not the parser's own words, which can hold a piece of the file.
    let channel: Channel = serde_json::from_str(&text)
        .ok()
        .filter(|channel: &Channel| channel.schema_version == SCHEMA)
        .ok_or_else(|| format!("{shown} is nothing this recmcp knows"))?;
    // A number is given out again once its account is gone.
    if channel.uid != uid
        || account::user_info(uid).map(|info| info.name).as_ref() != Some(&channel.name)
    {
        return Err(format!("{shown} was made for another account"));
    }
    Ok(Some(channel))
}

#[cfg(feature = "system")]
/// Send the agent's words to the person of this account.
pub(crate) fn tell(text: &str, urgent: bool) -> Result<(), String> {
    let channel = find(account::euid())
        .map_err(|why| format!("Messages to the person do not work here: {why}. {}", way_on()))?
        .ok_or_else(|| format!("Messages to the person are not set up on this computer. {} Until then, say it in the chat.", way_on()))?;
    let title = format!("{}: your agent", mcp::system());
    send(&channel, &title, text, urgent, Instant::now() + PATIENCE).map_err(|why| {
        format!(
            "The message was not sent: {why}. Say it in the chat instead, or try once more later."
        )
    })
}

/// Why `recmcp tell` sent nothing.
pub enum Untold {
    /// The account has no channel set up: exit status 3.
    NotSetUp(String),
    /// Anything else: exit status 1.
    Failed(String),
}

/// `recmcp tell --user NAME`, which root runs: the message on standard input
/// to the person of that account.
pub fn tell_for(account: &str) -> Result<(), Untold> {
    let until = Instant::now() + TELL_WITHIN;
    let failed = |why: String| Untold::Failed(why);
    if account::euid() != 0 {
        return Err(failed(
            format!(
                "This needs root. Run `{}`, with the message on standard input.",
                crate::rights::this_as_admin("tell --user NAME")
            ),
        ));
    }
    as_root().map_err(|why| failed(format!("{why:#}")))?;
    // By name, or by number where no account is named so.
    let uid = match account::named(account).map_err(|why| failed(format!("{why:#}")))? {
        Some(found) => Some(found.uid),
        None => account
            .parse()
            .ok()
            .filter(|uid| account::user_info(*uid).is_some()),
    };
    let uid = uid.ok_or_else(|| {
        failed(format!(
            "There is no account `{}` here. Name one of this computer, or its number.",
            clean::clean(account, 64)
        ))
    })?;
    let channel = find(uid)
        .map_err(|why| failed(format!("Messages to the person do not work here: {why}. {}", way_on())))?
        .ok_or_else(|| {
            Untold::NotSetUp(format!(
                "No messages are set up for this account. {}",
                way_on()
            ))
        })?;
    let text = message(until).map_err(failed)?;
    let title = format!("{}: your agent", mcp::system());
    send(&channel, &title, &text, false, until)
        .map_err(|why| failed(format!("The message was not sent: {why}. Try once more later.")))
}

/// The message on standard input, cut at [`LONGEST`] characters.
fn message(until: Instant) -> Result<String, String> {
    // No character is longer than four bytes.
    let most = LONGEST * 4;
    let mut input = io::stdin().lock();
    let mut read = Vec::new();
    let mut piece = [0u8; 4096];
    while read.len() < most {
        let mut wait = libc::pollfd {
            fd: 0,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = loop {
            let left = until.saturating_duration_since(Instant::now());
            let millis = i32::try_from(left.as_millis()).unwrap_or(i32::MAX);
            let r = unsafe { libc::poll(&mut wait, 1, millis) };
            if r < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    if Instant::now() >= until {
                        break 0;
                    }
                    continue;
                }
                return Err(format!("Standard input could not be read ({error})."));
            }
            break r;
        };
        if ready == 0 {
            return Err("Nothing was sent: standard input did not end. Write the message and close it.".to_string());
        }
        match input.read(&mut piece) {
            Ok(0) => break,
            Ok(count) => read.extend_from_slice(&piece[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(format!("Standard input could not be read ({error}).")),
        }
    }
    let text = clean::plain(&String::from_utf8_lossy(&read));
    let text: String = text.trim().chars().take(LONGEST).collect();
    if text.is_empty() {
        return Err("The message is empty. Write it on standard input.".to_string());
    }
    Ok(text)
}

/// One message through ntfy, given up at `until`. An error says why, and never
/// the topic.
fn send(
    channel: &Channel,
    title: &str,
    text: &str,
    urgent: bool,
    until: Instant,
) -> Result<(), String> {
    let body = json!({
        "topic": channel.topic,
        "title": title,
        "message": text,
        "priority": if urgent { 5 } else { 3 },
    })
    .to_string();
    // JSON has no line break in it; the other two mean something in curl's
    // quotes.
    let quoted = body.replace('\\', "\\\\").replace('"', "\\\"");
    let asked = format!(
        "url = \"{}/\"\nheader = \"Content-Type: application/json\"\ndata-raw = \"{quoted}\"\n",
        channel.server
    );
    let curl = ops::tool("curl");
    let seconds = until
        .saturating_duration_since(Instant::now())
        .as_secs()
        .max(1)
        .to_string();
    let mut child = Command::new(&curl)
        // First, so that no file of the account's changes what it does.
        .args(["-q", "--silent", "--show-error", "--fail", "--globoff"])
        .args(["--max-time", &seconds, "--output", "/dev/null", "--config", "-"])
        .current_dir("/")
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("{curl} could not be started ({error})"))?;
    let given = child
        .stdin
        .take()
        .expect("standard input is piped")
        .write_all(asked.as_bytes());
    // It says a line at most, so it never waits for this to be read.
    while matches!(child.try_wait(), Ok(None)) {
        if Instant::now() >= until {
            let _ = child.kill();
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let out = child
        .wait_with_output()
        .map_err(|error| format!("{curl} could not be followed ({error})"))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr).replace(&channel.topic, "TOPIC");
        return Err(format!(
            "{} did not take it ({})",
            channel.server,
            clean::clean(said.trim(), 300)
        ));
    }
    given.map_err(|error| format!("{curl} did not read it ({error})"))
}

// ---------------------------------------------------------- `recmcp messages`

/// `recmcp messages`, which the person runs themselves.
pub fn main(asked: Asked) -> anyhow::Result<()> {
    let Some(to) = asked.to else {
        return say();
    };
    if account::euid() != 0 {
        let word = match to {
            To::Ntfy { .. } => "ntfy",
            To::Off { .. } => "off",
        };
        bail!(
            "This needs root. Run `{}`.",
            crate::rights::this_as_admin(&format!("messages {word}"))
        );
    }
    as_root()?;
    match to {
        To::Ntfy {
            server,
            new,
            account,
        } => ntfy(server, new, account.as_deref()),
        To::Off { account } => {
            let (uid, name) = account_of(account.as_deref())?;
            match fs::remove_file(file(uid)) {
                Ok(()) => {
                    note(uid, "messages to the person turned off");
                    println!("The agent of `{name}` can send you no messages any more.");
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    println!("There were no messages set up for `{name}`.");
                }
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("could not remove {}", file(uid).display()));
                }
            }
            Ok(())
        }
    }
}

/// Whether messages are set up. An agent may read this, so it has no topic.
fn say() -> anyhow::Result<()> {
    // Whoever became root for this, with sudo or doas.
    let uid = match account::euid() {
        0 if cfg!(not(feature = "system")) => account_of(None)?.0,
        0 => match who_used() {
            Some(User::Number(uid)) => uid,
            // Root itself is uid 0, as with sudo: no account of a person's.
            Some(User::Name(name)) if account::named(&name)?.is_some_and(|account| account.uid == 0) => 0,
            None if ["SUDO_UID", "DOAS_USER"].iter().all(|name| std::env::var_os(name).is_none()) => 0,
            _ => account_of(None)?.0,
        },
        uid => uid,
    };
    match find(uid) {
        Ok(Some(channel)) => println!(
            "Your agent can send you messages, through ntfy on {}.\n\nShow the topic and send a test message: {}\nTurn them off: {}",
            channel.server,
            crate::rights::this_as_admin("messages ntfy"),
            crate::rights::this_as_admin("messages off")
        ),
        Ok(None) => println!("Your agent can send you no messages. {}", way_on()),
        Err(why) => bail!("Messages do not work here: {why}. {}", way_on()),
    }
    Ok(())
}

fn ntfy(server: Option<String>, new: bool, account: Option<&str>) -> anyhow::Result<()> {
    let (uid, name) = account_of(account)?;
    let there = find(uid).unwrap_or_else(|why| {
        eprintln!("What was set up does not count: {why}. It is made anew.");
        None
    });
    let kept =
        there.filter(|there| !new && server.as_ref().is_none_or(|server| *server == there.server));
    let made = kept.is_none();
    let channel = match kept {
        Some(channel) => channel,
        None => Channel {
            schema_version: SCHEMA,
            uid,
            name: name.clone(),
            server: server.unwrap_or_else(|| PUBLIC.to_string()),
            topic: topic()?,
        },
    };
    if made {
        keep(&channel)?;
        note(
            uid,
            &format!(
                "messages to the person go through ntfy on {}",
                channel.server
            ),
        );
    }

    let host = channel
        .server
        .split_once("://")
        .map_or("", |(_, host)| host);
    let plain = channel.server.starts_with("http://");
    let link = format!(
        "ntfy://{host}/{}?display={}{}",
        channel.topic,
        mcp::system().replace(' ', "-"),
        if plain { "&secure=false" } else { "" }
    );
    if cfg!(feature = "system") {
        println!("Your agent can now send messages to your phone.\n");
    } else {
        println!("Your phone is now told when an agent starts by itself and when it ends.\n");
    }
    println!("1. Install the app `ntfy` on your phone.");
    println!("2. Subscribe to your topic.");
    if io::stdout().is_terminal() {
        if let Some(drawn) = qr::draw(&link) {
            println!("   On Android, scan this with the camera:\n\n{drawn}");
        }
    }
    println!(
        "   Or, as on an iPhone, tap + in the app and type the topic:\n\n       {}\n",
        channel.topic
    );
    if channel.server != PUBLIC {
        println!("   Choose another server there: {}\n", channel.server);
    }
    println!(
        "Keep the topic to yourself: whoever knows it can read these messages and send you others."
    );
    println!(
        "The messages go through {}, which can read them too.",
        channel.server
    );
    if plain {
        println!("That address has no encryption, so everybody on the way can read them.");
    }
    println!("Every program that runs as `{name}` can read the topic, not only your agent.\n");
    let title = format!("{}: messages work", mcp::system());
    match send(
        &channel,
        &title,
        "This is the test message of `recmcp messages`.",
        false,
        Instant::now() + PATIENCE,
    ) {
        Ok(()) => println!("A test message was sent. It shows once you are subscribed."),
        Err(why) => bail!(
            "It is set up, but the test message was not sent: {why}. Try again with `{}`.",
            crate::rights::this_as_admin("messages ntfy")
        ),
    }
    println!("\nTo turn them off: {}", crate::rights::this_as_admin("messages off"));
    Ok(())
}

/// Write it where the account can read it and nobody else but root.
fn keep(channel: &Channel) -> anyhow::Result<()> {
    let wrong = |why: String| anyhow::anyhow!("Nothing was set up: {why}.");
    let group = account::named(&channel.name)?
        .with_context(|| format!("There is no account `{}` here.", channel.name))?
        .gid;
    if let Some(other) = shares(group, &channel.name)? {
        return Err(wrong(format!(
            "the topic is a secret of `{}`, and the group of that account also has {other} in it",
            channel.name
        )));
    }
    root_alone(Path::new(FOLDER)).map_err(wrong)?;
    fs::create_dir_all(FOLDER).with_context(|| format!("could not make {FOLDER}"))?;
    let text = serde_json::to_string_pretty(channel)? + "\n";
    write_whole(&file(channel.uid), text.as_bytes(), 0o640, Some(group), |_| {
        Ok(())
    })
}

/// Who else is in the group of an account, as /etc says it.
fn shares(group: u32, name: &str) -> anyhow::Result<Option<String>> {
    let read =
        |path: &str| fs::read_to_string(path).with_context(|| format!("could not read {path}"));
    let number = group.to_string();
    let accounts = read("/etc/passwd")?;
    let groups = read("/etc/group")?;
    let first = accounts.lines().filter_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        (fields.nth(2)? == number).then_some(name)
    });
    let members = groups.lines().filter_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        (fields.len() == 4 && fields[2] == number).then(|| fields[3].split(','))
    });
    let other = first
        .chain(members.flatten())
        .find(|other| !other.is_empty() && *other != name)
        .map(|other| format!("`{other}`"));
    Ok(other)
}

/// A name nobody guesses, that a person can type on a phone: 80 bits, without
/// the letters that look like digits.
fn topic() -> anyhow::Result<String> {
    const LETTERS: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";
    let mut random = [0u8; 16];
    fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut random))
        .context("could not read /dev/urandom")?;
    let name: String = random
        .iter()
        .map(|byte| LETTERS[usize::from(byte % 32)] as char)
        .collect();
    Ok(format!("recmcp-{name}"))
}
