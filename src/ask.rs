//! The question before a change, and the only way to one.
//!
//! [`need`] gives an [`Allowed`], and nothing outside this file can make one:
//! its fields are private. [`crate::run::start`] takes nothing else. So a tool
//! that forgets to ask does not compile.
//!
//! A yes comes from the host and from nowhere else: as the answer to a question
//! this process sent and still waits for (the older versions), or with the
//! `requestState` this process made for the same call (2026-07-28). Both are
//! good once. What else goes on without a question is in [`need`], in one
//! place and in order.

use crate::clean;
#[cfg(feature = "system")]
use crate::host::{as_admin, service_command};
use crate::mcp::{self, Heard};
use crate::ops::{self, Context, Op, Prepared};
use crate::run;
use crate::tools::{Caller, Side, Tool};
use crate::wire::{Failure, FailureKind, NewRun, RunTask};
use hmac::{Hmac, Mac};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

/// How long a question is open. Later is no answer.
const OPEN: Duration = Duration::from_secs(10 * 60);
/// How long a pass is good for.
const PASS: Duration = Duration::from_secs(60 * 60);
/// The longest question, in bytes.
const LONGEST: usize = 2048;
/// How many passes are good at one time; the oldest goes first.
const MOST_PASSES: usize = 64;

/// The changes that need no question: they delete what Recipe can fetch or
/// make again, or fetch a source's list. Every other one is asked about, also
/// one that nobody thought of here, and so is a cleanup of one program, and
/// fetching the lists of the system's sources ([`unasked`]).
const UNASKED: &[&str] = &[
    "recipe.cleanup",
    "recipe.cleanup-logs",
    "recipe.refresh",
    "logs.change",
];

/// Whether a change goes on without a question. `recipe cleanup NAME` runs the
/// recipe's own `cleanup` function, which may start programs and reach the
/// network, so with a name it is asked about; without one no recipe runs.
/// `recipe refresh` for everyone is root fetching from the addresses of the
/// system's sources, and is asked about every time.
fn unasked(binding: &Binding) -> bool {
    let everyone = binding.args.get("place").and_then(Value::as_str) == Some("everyone");
    UNASKED.contains(&binding.op.name)
        && !(binding.op.name == "recipe.cleanup"
            && binding
                .args
                .get("name")
                .is_some_and(|name| !name.is_null()))
        && !(binding.op.name == "recipe.refresh" && everyone)
}

/// Whether a tool's change can need a yes, as the host is told with
/// `--host-asks`. Every tool of the agent that changes something goes through
/// [`need`], but for the one that stops a run, which is always allowed.
pub fn may_need_yes(tool: &Tool) -> bool {
    tool.side == Side::Agent
        && !tool.read_only
        && !matches!(tool.name, "stop_run" | "login_page_preview" | "logs_change")
}

/// What a pass is good for: the agent's tool, and the operation behind it.
const PASSABLE: &[(&str, &str)] = &[
    ("run_command", "command.run"),
    ("write_file", "files.write"),
];

/// The third choice, for those two.
const EVERY_COMMAND: &str =
    "Run every command for one hour (they can also install and remove software)";
const EVERY_FILE: &str =
    "Write every file and run every command for one hour (they can also install and remove software)";

/// The name of the one question of a call, and of its one field.
const QUESTION: &str = "question";
const CHOICE: &str = "choice";

const NO: &str =
    "The person said no. Nothing was changed. Do not ask again unless they bring it up.";
const SILENCE: &str =
    "Nobody answered in ten minutes, and that is a no. Nothing was changed. Do not ask again unless the person brings it up.";
const NOT_SHOWN: &str =
    "The host did not show the question, so nobody said yes. Nothing was changed.";
/// A no that came sooner than a person can read the question was given by the
/// host or its program, not by a person. 24 ms was seen from a chat program that
/// announced forms and answered them itself.
const FASTEST: u64 = 1000;
const UNSEEN: &str = "Nothing was changed. The question was turned down faster than a person can read it, so this chat program most likely never showed it. Do not call this again in this chat. Tell the person: they can let the chat program ask instead, by adding recmcp with `--host-asks`.";
const TAKEN_BACK: &str =
    "The host took the call back before anybody said yes. Nothing was changed.";

/// What the person is asked, built from checked facts only.
///
/// With 2026-07-28 a tool builds it a second time when the answer comes, and
/// the yes is for exactly this text: the same facts must give the same words,
/// so nothing random, no time and no free space belongs in it. What cannot be
/// seen in it is spelled out before it is asked ([`clean::visible`]).
#[derive(Debug, Clone)]
pub struct Question {
    /// The whole question, at most 2 KB. A longer one is refused.
    pub text: String,
    /// The two choices, as `Install` and `Do not install`. For the tools a
    /// pass is good for, the third one is added here.
    pub yes: String,
    pub no: String,
}

/// What a yes is for: this change and no other.
#[derive(Debug, Clone)]
pub struct Binding {
    pub tool: &'static str,
    pub op: &'static Op,
    pub args: Value,
    /// Each recipe that would run, with its `approval` digest as `recipe info
    /// --json` gave it when the question was made. Recipe is given them
    /// ([`crate::ops::Context::approvals`]) and starts nothing when one differs.
    pub approvals: Vec<(String, String)>,
    /// The pass the caller sent along, for `run_command` and `write_file`.
    /// Anything else than a good one means that the person is asked.
    pub pass: Option<String>,
}

/// Who said yes, as `confirmed_by` says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfirmedBy {
    /// The person, in answer to the question.
    Person,
    /// The host cannot show a question: its own approval was the only check.
    Host,
    /// This change needs no question.
    Nobody,
}

impl ConfirmedBy {
    /// As the record of a run has it.
    fn kept(self) -> Option<String> {
        match self {
            ConfirmedBy::Person => Some("person".to_string()),
            ConfirmedBy::Host => Some("host".to_string()),
            ConfirmedBy::Nobody => None,
        }
    }
}

/// A change that may happen, once.
pub struct Allowed {
    prepared: Prepared,
    confirmed_by: ConfirmedBy,
    new_pass: Option<String>,
    /// It needs root, and root's helper does it under the account's grant: what
    /// the helper is asked.
    #[cfg(feature = "system")]
    through_helper: Option<crate::helper::Do>,
}

/// What became of an [`Allowed`].
pub enum Done {
    /// It goes on as a run.
    Run(NewRun),
    /// It is done, and this is the answer.
    Answer(Value),
}

impl Allowed {
    pub fn confirmed_by(&self) -> ConfirmedBy {
        self.confirmed_by
    }

    /// The pass the person just gave, for one hour of commands. The tool puts
    /// it into this one answer (`pass`) and nowhere else.
    pub fn new_pass(&self) -> Option<&str> {
        self.new_pass.as_deref()
    }

    /// Do it: start its run, or carry it out here.
    pub fn carry_out(self) -> Result<Done, Failure> {
        #[cfg(feature = "system")]
        if let (Prepared::Read(_), Some(asked)) = (&self.prepared, &self.through_helper) {
            return crate::helper::change(asked.clone()).map(Done::Answer);
        }
        match self.prepared {
            Prepared::Run(_) => run::start(self).map(Done::Run),
            Prepared::Read(read) => read.carry_out_unasked().map(Done::Answer),
        }
    }

    /// Whether [`run::start`] hands it to root's helper.
    #[cfg(feature = "system")]
    pub(crate) fn through_helper(&self) -> bool {
        self.through_helper.is_some()
    }

    /// The task of its run.
    pub(crate) fn into_task(self) -> Result<RunTask, Failure> {
        match self.prepared {
            Prepared::Run(mut task) => {
                task.confirmed_by = self.confirmed_by.kept();
                Ok(task)
            }
            Prepared::Read(_) => Err(Failure::new(
                FailureKind::Failed,
                "This change is not a run.",
            )),
        }
    }
}

/// Why a tool ends without its answer. `?` passes it on to `mcp.rs`.
pub enum Stop {
    /// It failed, or was refused: `isError`.
    Failed(Failure),
    /// It failed, and the program that answered says more than a `Failure`
    /// holds: `isError`, with this answer.
    Answered(Box<crate::tools::Reply>),
    /// The person said no. That is an ordinary answer, in these words.
    No(String),
    /// A no that nobody can have given: too fast. It says so, and is no yes.
    Unseen(String),
    /// The host must ask first: the `input_required` answer, made here.
    Asking(Value),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Stop::Failed(failure)
    }
}

/// Ask, if this change needs it, and allow it if the answer is yes. Which
/// changes need a question is decided here and not by the tool: without a
/// `question` a change that needs one is refused.
///
/// What is wrong with the change itself is said before anybody is asked.
pub fn need(
    question: Option<Question>,
    binding: Binding,
    caller: &Caller,
) -> Result<Allowed, Stop> {
    let op = binding.op;
    let host = caller.host;
    // The tool is the one the host named, whatever the tool says it is.
    if binding.tool != host.called() || !op.changes {
        return Err(fault(format!(
            "`{}` may not carry out `{}`.",
            host.called(),
            op.name
        )));
    }
    // Where a grant of the person's lets root's helper do it, that goes on. A
    // program that has another place for administrator access has no helper.
    #[cfg(feature = "system")]
    let through_helper = ops::needs_root(op, &binding.args) && caller.options.admin_at.is_none();
    #[cfg(not(feature = "system"))]
    let through_helper = false;
    // The level that takes: `prepare` was the yes to what can be thrown away
    // again, and `change` is a yes to nothing yet.
    #[cfg(feature = "system")]
    let prepares =
        through_helper && crate::helper::may(op, &binding.args)? == crate::grant::Level::Prepare;
    #[cfg(not(feature = "system"))]
    let prepares = false;
    if ops::needs_root(op, &binding.args) && !through_helper {
        return Err(ops::needs_admin(caller.options.admin_at.as_deref()).into());
    }
    let mut context = Context::new(caller.surface, caller.options.dev, caller.side.by());
    context.approvals = binding.approvals.clone();
    let prepared = ops::prepare(op, &binding.args, &context)?;
    let allowed = |confirmed_by, new_pass| {
        // The last look before it starts: the host may have taken the call
        // back while the answer was on its way.
        if host.taken_back() {
            return Err(Stop::No(TAKEN_BACK.to_string()));
        }
        Ok(Allowed {
            prepared,
            confirmed_by,
            new_pass,
            #[cfg(feature = "system")]
            through_helper: through_helper.then(|| crate::helper::Do {
                op: op.name.to_string(),
                args: binding.args.clone(),
                by: caller.side.by(),
                confirmed_by: ConfirmedBy::kept(confirmed_by),
            }),
        })
    };

    if prepares || unasked(&binding) {
        return allowed(ConfirmedBy::Nobody, None);
    }
    let answers = host.answers();
    let passable = caller.side == Side::Agent && PASSABLE.contains(&(binding.tool, op.name));
    if passable
        && binding
            .pass
            .as_deref()
            .is_some_and(|pass| answers.is_pass(pass))
    {
        return allowed(ConfirmedBy::Person, None);
    }
    let Some(question) = question else {
        return Err(fault(format!(
            "`{}` needs a question, and has none.",
            op.name
        )));
    };
    // A call that brings an answer is judged by it, whatever it says about
    // what the host can do: a no must never turn into "nobody could be asked".
    // With `--host-asks` the host's own question is the only one: this program
    // asks none, whatever the host says it can show. Server option only.
    let host_asks = host.leaves_asking();
    if (!host.can_ask() || host_asks) && host.brought().is_none() {
        return match caller.side {
            // The host need not have asked anybody before a page's call.
            Side::Page => Err(Failure::new(FailureKind::AskAgent, wish(&binding)).into()),
            // A grant is not a yes to a change of the running system. The
            // host's own approval is not asked for, unless it says it is.
            #[cfg(feature = "system")]
            Side::Agent if through_helper && !host_asks => Err(Failure::new(
                FailureKind::Refused,
                format!(
                    "Nothing was changed. Each change of the running system asks the person first, and this host cannot show them a question. The person can do it in a terminal: `{}`. Or they can start recmcp with `--host-asks`, so that the chat program asks them.",
                    in_terminal(op.name, &binding.args)
                ),
            )
            .into()),
            Side::Agent if caller.options.strict => Err(Failure::new(
                FailureKind::Refused,
                "Nothing was changed. This host cannot show the person a question, and this server was started with --strict, which changes nothing without one. The person can do it in a terminal of this system, or start the server without --strict.",
            )
            .into()),
            Side::Agent => allowed(ConfirmedBy::Host, None),
        };
    }

    let asked = Asked::new(question, passable, op)?;
    let said = if host.asks_by_answer() {
        match answers.answered(&asked, &binding, caller)? {
            Some((said, took)) => unseen(said, took)?,
            None if host.can_ask() && !host_asks => {
                return Err(Stop::Asking(answers.ask(&asked, &binding, caller)?))
            }
            None => return Err(Failure::new(
                FailureKind::Refused,
                "Nothing was changed. The answer that came with this call is not for it, or it is too old. Make the call again without it, and the person is asked anew.",
            )
            .into()),
        }
    } else {
        let sent = now();
        let until = sent + OPEN.as_millis() as u64;
        match host.ask(asked.request(), &|| now() >= until) {
            Heard::Answer(answer) => unseen(asked.said(&answer), now().saturating_sub(sent))?,
            Heard::Error => return Err(Stop::No(NOT_SHOWN.to_string())),
            Heard::Nothing => return Err(Stop::No(SILENCE.to_string())),
            Heard::TakenBack => return Err(Stop::No(TAKEN_BACK.to_string())),
        }
    };
    match said {
        Said::Yes => allowed(ConfirmedBy::Person, None),
        Said::EveryCommand => {
            let pass = answers.new_pass()?;
            allowed(ConfirmedBy::Person, Some(pass))
        }
        Said::No => Err(Stop::No(NO.to_string())),
    }
}

/// What was said, unless it is a no that came too fast to be a person's. Only
/// a no is looked at: a yes is judged as it always was, however fast.
fn unseen(said: Said, took: u64) -> Result<Said, Stop> {
    if said == Said::No && took < FASTEST {
        return Err(Stop::Unseen(UNSEEN.to_string()));
    }
    Ok(said)
}

fn fault(text: String) -> Stop {
    Stop::Failed(Failure::new(
        FailureKind::Failed,
        format!("Nothing was changed: {text} This is a fault in this program."),
    ))
}

/// A word for a shell: as it is where it has only plain characters, else in
/// single quotes.
#[cfg(feature = "system")]
pub(crate) fn quoted(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|each| each.is_ascii_alphanumeric() || "/._-:@%+=,".contains(each))
    {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// What the person types for a change that asks: the one command, or the two,
/// that do the same.
#[cfg(feature = "system")]
pub(crate) fn in_terminal(op: &str, args: &Value) -> String {
    let set = |name: &str| args.get(name).and_then(Value::as_bool) == Some(true);
    let text = |name: &str| args.get(name).and_then(Value::as_str).unwrap_or_default();
    let takes = || {
        let mut words = String::new();
        for (key, root) in [("take_a", "A"), ("take_b", "B")] {
            let ids = args.get(key).and_then(Value::as_array);
            for id in ids.into_iter().flatten().filter_map(Value::as_str) {
                words.push_str(&format!(" --take {root} {}", quoted(id)));
            }
        }
        words
    };
    let command = match op {
        "recab.copy" | "recab.merge" | "recab.update" => format!(
            "{}{}{}{}{}{}",
            op.replace('.', " "),
            takes(),
            if set("reinstall") { " --reinstall" } else { "" },
            if set("yes") { " --yes" } else { "" },
            if set("fresh") { " --fresh" } else { "" },
            if set("allow_no_unlock") { " --allow-initramfs-without-unlock" } else { "" },
        ),
        "release.apply" => format!(
            "recupdate apply{}{}",
            if set("reinstall") { " --reinstall" } else { "" },
            if set("allow_no_unlock") { " --allow-initramfs-without-unlock" } else { "" }
        ),
        "recab.boot-other" if set("cancel") => "recab boot-other --cancel".to_string(),
        "recab.boot-other" if set("older") => "recab boot-other --older".to_string(),
        "recab.boot-other" => "recab boot-other".to_string(),
        "recab.keep" => "recab keep".to_string(),
        "recab.settings-reset" => format!("recab settings reset {}", text("path")),
        "recipe.source-add" => match (text("address"), text("folder")) {
            (address, "") if text("branch").is_empty() => {
                format!("recipe source add {}", quoted(address))
            }
            (address, "") => format!(
                "recipe source add {} --branch {}",
                quoted(address),
                quoted(text("branch"))
            ),
            (_, folder) => format!("recipe source add --path {}", quoted(folder)),
        },
        "recipe.source-remove" => format!("recipe source remove {}", quoted(text("name"))),
        "recipe.refresh" if text("source").is_empty() => "recipe refresh".to_string(),
        "recipe.refresh" => format!("recipe refresh {}", quoted(text("source"))),
        "recipe.cleanup" | "recipe.cleanup-logs" => {
            let part = match (op, text("what")) {
                ("recipe.cleanup-logs", _) => " --logs",
                (_, "downloads") => " --downloads",
                (_, "build") => " --build",
                _ => "",
            };
            format!("recipe cleanup{part} --state-dir /var/lib/recipe/system-producer/state")
        }
        "recipe.recover" => "recipe --system recover".to_string(),
        "recipe.install" => format!("recipe --system install {}", text("name")),
        "recipe.remove" => format!("recipe --system remove {}", text("name")),
        "recipe.update" => format!(
            "recipe --system update {}",
            args.get("names")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        ),
        "services.do" => service_command(text("action"), text("unit")),
        "firewall.change" => {
            let mut command = format!(
                "recfirewall change {} {}",
                text("action"),
                quoted(text("port"))
            );
            let from: Vec<&str> = args
                .get("from")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            if !from.is_empty() {
                command.push_str(&format!(" --from={}", quoted(&from.join(","))));
            }
            if !text("why").is_empty() {
                command.push_str(&format!(" --why={}", quoted(text("why"))));
            }
            command
        }
        "network.port" | "network.service" => crate::ops::firewalld::in_terminal(op, args),
        "system.restart" => "reboot".to_string(),
        "recipes.put" => format!(
            "install -m 644 {name}.rhai /var/lib/recipe/recipes/{name}.rhai",
            name = text("name")
        ),
        "login_page.publish" => format!(
            "reclogin-page publish --target {} --preview {} --preview-dir {}",
            quoted(text("target")),
            quoted(text("preview_id")),
            quoted(text("preview_dir"))
        ),
        "login_page.remove" => format!(
            "reclogin-page remove --confirm --target {}",
            quoted(text("target"))
        ),
        "logs.change" => {
            let mut command = format!("recmcp logs-change --action={}", quoted(text("action")));
            if !text("size").is_empty() {
                command.push_str(&format!(" --size={}", quoted(text("size"))));
            }
            if let Some(d) = args.get("days").and_then(Value::as_u64) {
                command.push_str(&format!(" --days={d}"));
            }
            if !text("service").is_empty() {
                command.push_str(&format!(" --service={}", quoted(text("service"))));
            }
            if let Some(l) = args.get("lines").and_then(Value::as_u64) {
                command.push_str(&format!(" --lines={l}"));
            }
            if !text("why").is_empty() {
                command.push_str(&format!(" --why={}", quoted(text("why"))));
            }
            command
        }
        other => format!("recab, for {other}"),
    };
    as_admin(&command)
}

/// The sentence a page hands to the agent where this host shows no question:
/// made from the operation and its checked names, and from nothing else.
fn wish(binding: &Binding) -> String {
    let args = &binding.args;
    // Only a full system has software for everyone.
    let everyone = args.get("place").and_then(Value::as_str) == Some("everyone");
    let here = format!("{}{}", mcp::system(), if everyone { " for everyone" } else { "" });
    let one = |name: &str| args.get(name).and_then(Value::as_str);
    let names = match args.get("names").and_then(Value::as_array) {
        Some(names) => names
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        None => one("name").unwrap_or_default().to_string(),
    };
    let sentence = match binding.op.name {
        "recipe.install" | "recipe.install-many" => format!("Install {names} in {here}."),
        "recipe.update" => format!("Update {names} in {here}."),
        "recipe.remove" | "recipe.remove-many" => {
            if args.get("only_program").and_then(Value::as_bool) == Some(true) {
                format!("Remove {names} from {here}, and keep its downloads and build material.")
            } else {
                format!("Remove {names} from {here}.")
            }
        }
        "recipe.download" => format!("Run `recipe download {names}` in {here}."),
        "recipe.build" => format!("Run `recipe build {names}` in {here}."),
        "recipe.cleanup" => match one("what") {
            Some(what) => format!("Run `recipe cleanup {names} --{what}` in {here}."),
            None => format!("Run `recipe cleanup {names}` in {here}."),
        },
        "recipe.remove-image" => format!("Run `recipe runtime remove` in {here}."),
        "recipe.source-add" => format!(
            "Add the recipe source {} in {here}.",
            one("address").or(one("folder")).unwrap_or_default()
        ),
        "recipe.source-remove" => format!("Remove the recipe source {names} in {here}."),
        "recipe.refresh" => match one("source") {
            Some(source) => format!("Fetch the list of the recipe source {source} in {here}."),
            None => format!("Fetch the lists of every recipe source in {here}."),
        },
        "recipe.cleanup-logs" => format!("Run `recipe cleanup --logs` in {here}."),
        "recipes.put" => format!(
            "Put the recipe {} into the system's own recipes of {here}.",
            one("name").unwrap_or_default()
        ),
        other => format!("Carry out `{other}` in {here}."),
    };
    clean::clean(&sentence, 1024).replace('\n', " ")
}

// ---------------------------------------------------------------- the question

/// What the person answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Said {
    Yes,
    EveryCommand,
    No,
}

/// A question as it goes out.
struct Asked {
    text: String,
    yes: String,
    every: Option<&'static str>,
    no: String,
}

impl Asked {
    fn new(question: Question, passable: bool, op: &Op) -> Result<Asked, Stop> {
        let asked = Asked {
            text: clean::visible(&question.text),
            yes: clean::visible(&question.yes),
            every: passable.then_some(if op.name == "files.write" {
                EVERY_FILE
            } else {
                EVERY_COMMAND
            }),
            no: clean::visible(&question.no),
        };
        if asked.yes.is_empty() || asked.no.is_empty() || asked.yes == asked.no {
            return Err(fault(format!(
                "the question for `{}` has no two answers.",
                op.name
            )));
        }
        if asked.text.len() > LONGEST {
            let instead = match op.name {
                "command.run" => {
                    "Write the command to a file with `write_file`, and run that file."
                }
                _ => "Ask for less in one call. What cannot be asked for in less, the person can do in a terminal of this system.",
            };
            return Err(Stop::Failed(Failure::new(
                FailureKind::Refused,
                format!("Nothing was changed. The question for this would be longer than 2 KB, and nobody can check that before saying yes. {instead}"),
            )));
        }
        Ok(asked)
    }

    /// The parameters of `elicitation/create`, in the form every version
    /// knows: one required choice, and none made beforehand.
    fn request(&self) -> Value {
        let mut choices = vec![self.yes.as_str()];
        choices.extend(self.every);
        choices.push(&self.no);
        json!({
            "message": self.text,
            "requestedSchema": {
                "type": "object",
                "properties": {
                    CHOICE: { "type": "string", "title": "Your answer", "enum": choices }
                },
                "required": [CHOICE]
            }
        })
    }

    /// Only "accept" with the right choice is a yes. Everything else is a no,
    /// also what cannot be read.
    fn said(&self, answer: &Value) -> Said {
        if answer.get("action").and_then(Value::as_str) != Some("accept") {
            return Said::No;
        }
        match answer
            .get("content")
            .and_then(|content| content.get(CHOICE))
            .and_then(Value::as_str)
        {
            Some(choice) if choice == self.yes => Said::Yes,
            Some(choice) if Some(choice) == self.every => Said::EveryCommand,
            _ => Said::No,
        }
    }
}

// ------------------------------------------------------------- what is kept

type Tag = Hmac<Sha256>;

/// What this process keeps about questions, for as long as it lives: the key
/// of the states it gives out, which of them were answered, and the passes.
/// Nothing here belongs to a connection or a conversation.
pub(crate) struct Answers {
    key: [u8; 32],
    /// The numbers of the states that came back, and when each one would have
    /// ended anyway.
    used: Mutex<HashMap<String, u64>>,
    /// Each pass under the key, and when it ends.
    passes: Mutex<Vec<([u8; 32], u64)>>,
}

impl Answers {
    pub(crate) fn new() -> anyhow::Result<Answers> {
        Ok(Answers {
            key: random()?,
            used: Mutex::default(),
            passes: Mutex::default(),
        })
    }

    /// The `input_required` answer.
    fn ask(&self, asked: &Asked, binding: &Binding, caller: &Caller) -> Result<Value, Stop> {
        let number = hex(&random::<16>().map_err(no_random)?);
        let at = now();
        let tag = self.seal(at, &number, asked, binding, caller).finalize();
        let mut request = asked.request();
        request["mode"] = json!("form");
        Ok(json!({
            "resultType": "input_required",
            "inputRequests": {
                QUESTION: { "method": "elicitation/create", "params": request }
            },
            "requestState": format!("{at}.{number}.{}", hex(&tag.into_bytes()))
        }))
    }

    /// What the host brought back with this call. None when it brought nothing
    /// that fits: a call without an answer, a state of another process or of
    /// another call, one that was changed, one that is too old, or a recipe
    /// that is not the same any more. Then the person is asked anew.
    fn answered(
        &self,
        asked: &Asked,
        binding: &Binding,
        caller: &Caller,
    ) -> Result<Option<(Said, u64)>, Stop> {
        let Some((state, responses)) = caller.host.brought() else {
            return Ok(None);
        };
        let mut parts = state.splitn(3, '.');
        let (Some(at), Some(number), Some(tag)) = (parts.next(), parts.next(), parts.next()) else {
            return Ok(None);
        };
        let (Ok(asked_at), Some(tag)) = (at.parse::<u64>(), unhex(tag)) else {
            return Ok(None);
        };
        // In one step, and in the same time wherever the two differ.
        if self
            .seal(asked_at, number, asked, binding, caller)
            .verify_slice(&tag)
            .is_err()
        {
            return Ok(None);
        }
        let ends = asked_at.saturating_add(OPEN.as_millis() as u64);
        let now = now();
        if now >= ends {
            return Ok(None);
        }
        {
            let mut used = lock(&self.used);
            used.retain(|_, ends| *ends > now);
            if used.insert(number.to_string(), ends).is_some() {
                return Err(Stop::Failed(Failure::new(
                    FailureKind::Refused,
                    "This answer was used already, and an answer is good once. Nothing was started a second time. `run_status` shows what was started the first time.",
                )));
            }
        }
        // The time since the state was sealed is the time the person had.
        let took = now.saturating_sub(asked_at);
        Ok(responses
            .get(QUESTION)
            .map(|answer| (asked.said(answer), took)))
    }

    /// Everything a yes is for, under the key: when it was asked and its
    /// number; the tool the host named and whose tool it is; its arguments as
    /// they came; the operation with its own; the recipes; and the words the
    /// person read.
    fn seal(
        &self,
        at: u64,
        number: &str,
        asked: &Asked,
        binding: &Binding,
        caller: &Caller,
    ) -> Tag {
        let sealed = json!([
            "recmcp question 1",
            at,
            number,
            match caller.side {
                Side::Agent => "agent",
                Side::Page => "page",
            },
            caller.host.called(),
            caller.host.arguments(),
            binding.op.name,
            binding.args,
            binding.approvals,
            [&asked.text, &asked.yes, &asked.no],
            asked.every,
        ]);
        let mut tag = self.tag();
        let mut bytes = Vec::new();
        canonical(&sealed, &mut bytes);
        tag.update(&bytes);
        tag
    }

    fn tag(&self) -> Tag {
        Tag::new_from_slice(&self.key).expect("a key of any length")
    }

    /// A pass for one hour. It is given to the caller and not kept: what is
    /// kept only recognises it.
    fn new_pass(&self) -> Result<String, Stop> {
        let pass = hex(&random::<16>().map_err(no_random)?);
        let now = now();
        let mut passes = lock(&self.passes);
        passes.retain(|(_, ends)| *ends > now);
        if passes.len() >= MOST_PASSES {
            passes.remove(0);
        }
        passes.push((
            self.passed(&pass).finalize().into_bytes().into(),
            now + PASS.as_millis() as u64,
        ));
        Ok(pass)
    }

    fn is_pass(&self, pass: &str) -> bool {
        let now = now();
        let mut good = false;
        for (tag, ends) in lock(&self.passes).iter() {
            // All of them, and each in the same time.
            good |= self.passed(pass).verify_slice(tag).is_ok() && *ends > now;
        }
        good
    }

    fn passed(&self, pass: &str) -> Tag {
        let mut tag = self.tag();
        tag.update(b"recmcp pass 1 ");
        tag.update(pass.as_bytes());
        tag
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// JSON with the fields of every object in one order: a host may write the
/// same arguments in another one the second time.
fn canonical(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Object(fields) => {
            let mut fields: Vec<_> = fields.iter().collect();
            fields.sort_by_key(|(name, _)| *name);
            out.push(b'{');
            for (name, value) in fields {
                canonical(&Value::String(name.clone()), out);
                out.push(b':');
                canonical(value, out);
                out.push(b',');
            }
            out.push(b'}');
        }
        Value::Array(items) => {
            out.push(b'[');
            for item in items {
                canonical(item, out);
                out.push(b',');
            }
            out.push(b']');
        }
        plain => out.extend_from_slice(plain.to_string().as_bytes()),
    }
}

/// Milliseconds since the computer started, the time it slept included: an
/// hour is an hour also where the lid was closed, and nobody can set it back.
fn now() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut time) };
    time.tv_sec as u64 * 1000 + time.tv_nsec as u64 / 1_000_000
}

fn random<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    let got = unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), N, 0) };
    if got == N as isize {
        Ok(bytes)
    } else {
        Err(std::io::Error::last_os_error())
    }
}

fn no_random(error: std::io::Error) -> Stop {
    fault(format!("no random number could be had ({error})."))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<[u8; 32]> {
    let text = text.as_bytes();
    if text.len() != 64 {
        return None;
    }
    let mut bytes = [0u8; 32];
    for (byte, pair) in bytes.iter_mut().zip(text.chunks(2)) {
        let digit = |digit: u8| char::from(digit).to_digit(16);
        *byte = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    Some(bytes)
}
