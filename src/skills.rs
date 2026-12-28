//! The extension `io.modelcontextprotocol/skills`, and the same files as
//! prompts, and the icon of the server.
//!
//! The skills are the folders of `skills/system` or `skills/container`
//! (Agent Skills format: a `SKILL.md` with `name` and `description`), packed
//! into the program as `web.rs` packs the pages. Which folder depends on the
//! build: a container is told nothing about roots or releases.
//!
//! Only 2026-07-28 has the extension, so only there is it declared and are
//! `skills/list` and `skills/get` answered. The files themselves are ordinary
//! resources: `resources/read` gives them in every version, so a host that
//! knows nothing of the extension can still read a skill it was pointed to.
//! `resources/list` names the pages and the skills' files, and the prompts are the
//! same in every version: neither depends on who asks.

use crate::mcp::Wrong;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;

/// The extension's name, as both sides declare it.
pub(crate) const KEY: &str = "io.modelcontextprotocol/skills";

const TYPE: &str = "text/markdown";

macro_rules! skill {
    ($folder:literal, $name:literal) => {
        (
            $name,
            include_str!(concat!("../skills/", $folder, "/", $name, "/SKILL.md")),
        )
    };
}

/// Every skill: its name, and its `SKILL.md`.
#[cfg(feature = "system")]
const SOURCES: &[(&str, &str)] = &[
    skill!("system", "software-with-recipe"),
    skill!("system", "change-with-recab"),
    skill!("system", "update-the-system"),
    skill!("system", "find-what-is-wrong"),
    skill!("system", "report-a-crash"),
    skill!("system", "write-a-recipe"),
    skill!("system", "react-to-events"),
    skill!("system", "login-page"),
    skill!("system", "kde-personalization"),
];
#[cfg(not(feature = "system"))]
const SOURCES: &[(&str, &str)] = &[
    skill!("container", "software-with-recipe"),
    skill!("container", "write-a-recipe"),
];

/// A text of ours as this system has it. The texts, tool descriptions and
/// skills, are written with `sudo`; where root's rights come from doas, the
/// word is `doas`. It stands in them for nothing but the command.
pub(crate) fn here(text: &str) -> String {
    #[cfg(feature = "system")]
    let text = &text.replace("sudo", crate::host::admin().name());
    text.to_string()
}

/// One skill, read once.
struct Skill {
    name: &'static str,
    /// The frontmatter, field by field as the file has it.
    frontmatter: Map<String, Value>,
    /// What follows the frontmatter.
    body: &'static str,
    text: &'static str,
}

fn all() -> &'static [Skill] {
    static ALL: OnceLock<Vec<Skill>> = OnceLock::new();
    ALL.get_or_init(|| {
        SOURCES
            .iter()
            .filter(|(name, _)| *name != "kde-personalization" || crate::tools::has_kde())
            .map(|(name, text)| {
                // Kept for as long as the server runs, as what is packed in is.
                #[cfg(feature = "system")]
                let firewalld = crate::ops::firewalld::instead();
                #[cfg(not(feature = "system"))]
                let firewalld = false;
                let text: &'static str =
                    here(&fitted(text, crate::tools::has_rules(), firewalld)).leak();
                let (frontmatter, body) = split(text);
                Skill {
                    name,
                    frontmatter,
                    body,
                    text,
                }
            })
            .collect()
    })
}

/// A file as it is served. The lines between `<!-- rules -->` and
/// `<!-- /rules -->` are about the tool `rules`, and left out where it is not
/// offered. Those of `recfirewall` and of `firewalld` are each left out where
/// the other is the firewall. The marks are left out everywhere.
fn fitted(text: &str, rules: bool, firewalld: bool) -> String {
    let mut left_out = false;
    text.split_inclusive('\n')
        .filter(|line| {
            let mark = line
                .trim_end()
                .strip_prefix("<!-- ")
                .and_then(|line| line.strip_suffix(" -->"));
            let (end, name) = match mark {
                Some(mark) => (mark.starts_with('/'), mark.trim_start_matches('/')),
                None => return !left_out,
            };
            let keep = match name {
                "rules" => rules,
                "recfirewall" => !firewalld,
                "firewalld" => firewalld,
                _ => return !left_out,
            };
            left_out = !end && !keep;
            false
        })
        .collect()
}

/// The frontmatter of a file, which holds `key: value` lines between two lines
/// of `---`, and the rest. The files are ours: nothing else is understood.
fn split(text: &'static str) -> (Map<String, Value>, &'static str) {
    let mut fields = Map::new();
    let Some(rest) = text.strip_prefix("---\n") else {
        return (fields, text);
    };
    let Some((head, body)) = rest.split_once("\n---\n") else {
        return (fields, text);
    };
    for line in head.lines() {
        if let Some((key, value)) = line.split_once(':') {
            fields.insert(key.trim().to_string(), json!(value.trim()));
        }
    }
    (fields, body)
}

fn uri(skill: &Skill) -> String {
    format!("skill://{}/SKILL.md", skill.name)
}

fn digest(text: &str) -> String {
    let sum = Sha256::digest(text.as_bytes());
    let mut hex = String::from("sha256:");
    for byte in sum {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

/// A skill as `skills/list` and `skills/get` give it.
fn entry(skill: &Skill) -> Value {
    json!({
        "uri": uri(skill),
        "frontmatter": skill.frontmatter,
        "resources": [{
            "uri": uri(skill),
            "digest": digest(skill.text),
            "size": skill.text.len(),
        }],
    })
}

fn bad(text: String) -> Wrong {
    Wrong::new(crate::mcp::BAD_PARAMETERS, text)
}

/// `skills/list`: every skill with its manifest. There are few, so one page.
pub(crate) fn list() -> Value {
    json!({ "skills": all().iter().map(entry).collect::<Vec<_>>() })
}

/// `skills/get`.
pub(crate) fn get(params: &Map<String, Value>) -> Result<Value, Wrong> {
    let wanted = params.get("uri").and_then(Value::as_str);
    all()
        .iter()
        .find(|skill| Some(uri(skill).as_str()) == wanted)
        .map(|skill| json!({ "skill": entry(skill) }))
        .ok_or_else(|| {
            bad("There is no skill with that `uri`. `skills/list` names them.".to_string())
        })
}

/// The file of a skill that `uri` names, for `resources/read`. None where it is
/// no skill's file.
pub(crate) fn read(uri_asked: &str) -> Option<Value> {
    all().iter().find(|skill| uri(skill) == uri_asked).map(|skill| {
        json!({ "contents": [{ "uri": uri(skill), "mimeType": TYPE, "text": skill.text }] })
    })
}

/// The `SKILL.md` of each skill as a resource, for `resources/list`.
pub(crate) fn resources() -> Vec<Value> {
    all()
        .iter()
        .map(|skill| {
            json!({
                "uri": uri(skill),
                "name": skill.name,
                "description": skill.frontmatter.get("description"),
                "mimeType": TYPE,
                "size": skill.text.len(),
            })
        })
        .collect()
}

/// `resources/directory/read`: the direct children of a folder of a skill. A
/// skill is one file, so its root holds that and nothing else is a folder.
pub(crate) fn directory(params: &Map<String, Value>) -> Result<Value, Wrong> {
    let wanted = params.get("uri").and_then(Value::as_str);
    all()
        .iter()
        .find(|skill| Some(format!("skill://{}", skill.name).as_str()) == wanted)
        .map(|skill| {
            json!({ "resources": [{
                "uri": uri(skill),
                "name": "SKILL.md",
                "mimeType": TYPE,
            }] })
        })
        .ok_or_else(|| bad("There is no such folder. `skills/list` names the skills.".to_string()))
}

/// `prompts/list`: one prompt for each skill, by the skill's name. The list is
/// the same for every host, so a host that shows skills and prompts both shows
/// each skill twice: as a skill the agent loads and as a command the person
/// types. That is two roles for one text, and the standard has no way to say
/// "only one of them" per host.
pub(crate) fn prompts() -> Value {
    json!({ "prompts": all().iter().map(|skill| json!({
        "name": skill.name,
        "title": skill.name.replace('-', " "),
        "description": skill.frontmatter.get("description"),
    })).collect::<Vec<_>>() })
}

/// `prompts/get`: the skill's words as the person's own message.
pub(crate) fn prompt(params: &Map<String, Value>) -> Result<Value, Wrong> {
    let wanted = params.get("name").and_then(Value::as_str);
    all()
        .iter()
        .find(|skill| Some(skill.name) == wanted)
        .map(|skill| {
            json!({
                "description": skill.frontmatter.get("description"),
                "messages": [{
                    "role": "user",
                    "content": { "type": "text", "text": skill.body.trim_start() },
                }],
            })
        })
        .ok_or_else(|| {
            bad("There is no prompt of that name. `prompts/list` names them.".to_string())
        })
}

// ------------------------------------------------------------------- the icon

/// The mark of this system, as a data URI. The files are the website's
/// favicons: under a kilobyte each, and in the colours of the system.
pub(crate) fn icons(system_build: bool) -> Value {
    let svg: &str = if system_build {
        let file = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        let name = file
            .lines()
            .find_map(|line| line.strip_prefix("NAME="))
            .unwrap_or_default()
            .to_ascii_lowercase();
        if name.contains("levitate") {
            include_str!("../icons/levitate.svg")
        } else if name.contains("ember") {
            include_str!("../icons/ember.svg")
        } else if name.contains("acorn") {
            include_str!("../icons/acorn.svg")
        } else {
            return json!([]);
        }
    } else {
        include_str!("../icons/acornoci.svg")
    };
    json!([{
        "src": format!("data:image/svg+xml;base64,{}", base64(svg.as_bytes())),
        "mimeType": "image/svg+xml",
        "sizes": ["any"],
    }])
}

fn base64(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = chunk.iter().enumerate().fold(0u32, |all, (at, byte)| {
            all | (u32::from(*byte) << (16 - 8 * at))
        });
        for at in 0..4 {
            if at <= chunk.len() {
                text.push(char::from(DIGITS[(group >> (18 - 6 * at) & 63) as usize]));
            } else {
                text.push('=');
            }
        }
    }
    text
}
