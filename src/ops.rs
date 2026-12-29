//! The operations a page or an agent may ask for: what a row of the table
//! says, the checks of its arguments, and how a read runs.
//!
//! Nothing here decides anything about software: each row names the command
//! that answers it, and the answer is what the command says.
//!
//! A program hands its sets of rows over in its [`Surface`]. A row carries the
//! function that builds its command ([`Op::build`]), so a set needs nothing
//! from the library but these types:
//!
//! ```ignore
//! match ops::prepare(op, args, &context)? {
//!     ops::Prepared::Run(task) => start it and answer `{"run": id}`,
//!     ops::Prepared::Read(read) => read.read(),
//! }
//! ```
//!
//! A [`Read`] starts its own commands, so that the exit status and standard
//! error are in hand when a command fails: exit 21 is `refused`, exit 13 or
//! an error of the class `permission` is `needs-admin`, anything else
//! `failed`, in the command's own words. Every command of a read starts in
//! `/`, under `LC_ALL=C`, with no standard input, in a process group of its
//! own; the time limit (60 seconds, 300 for `recipe.upstream`) is for the
//! whole answer, and a command that writes more than 16 MiB on standard output
//! is killed and answered `failed`. JSON answers are checked for their schema:
//! another number, a value that is not a whole number or a missing field is an
//! error that says what came ([`Schema`]).

use crate::wire::{By, EventSink, Failure, FailureKind, RunTask};
use crate::Surface;
use serde_json::{Map, Value};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::FileExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub mod container;
#[cfg(feature = "system")]
pub mod recab;
pub mod recipe;
#[cfg(feature = "system")]
pub mod firewalld;
#[cfg(feature = "system")]
pub mod journal;
#[cfg(feature = "system")]
pub mod kde;
#[cfg(feature = "system")]
pub mod login_page;
#[cfg(feature = "system")]
pub mod system;

// ------------------------------------------------------------------ the table

/// One row of the table: its name, the arguments it takes, who runs it, and
/// how it answers.
#[derive(Debug, Clone, Copy)]
pub struct Op {
    pub name: &'static str,
    pub arguments: &'static [Argument],
    pub who: Who,
    pub answer: Answer,
    /// True for the rows that change something. A page's read never runs one,
    /// and neither does a tool that did not ask first (`ask.rs`).
    pub changes: bool,
    /// What carries it out, from its checked arguments.
    pub build: Build,
}

/// Work out what carries a checked ask out. Arguments that only make sense
/// together are checked here too.
pub type Build = fn(&Call, &Context) -> Result<Prepared, Failure>;

/// The check of an argument that only one set knows ([`Kind::Other`]): the
/// value as the command gets it, or what is wrong with it.
pub type Check = fn(&Op, &Argument, &Value) -> Result<Value, Failure>;

/// One argument of an operation, checked before any command line is built.
#[derive(Debug, Clone, Copy)]
pub struct Argument {
    pub name: &'static str,
    pub kind: Kind,
    /// False when the argument may be left out.
    pub required: bool,
}

impl Argument {
    pub const fn new(name: &'static str, kind: Kind) -> Self {
        Argument {
            name,
            kind,
            required: true,
        }
    }

    /// The same argument, which may be left out.
    pub const fn optional(self) -> Self {
        Argument {
            required: false,
            ..self
        }
    }
}

/// What an argument holds.
#[derive(Debug, Clone, Copy)]
pub enum Kind {
    /// `"me"` or `"everyone"`.
    Place,
    /// A list of names.
    Names,
    /// A name: `[a-z0-9._-]{1,128}`, optionally after `SOURCE:`.
    Name,
    /// A source name: `[a-z0-9._-]{1,128}`.
    Source,
    /// A path.
    Path,
    /// An address a source is fetched from.
    Address,
    /// A folder, for a source that is one.
    Folder,
    /// True, false or absent, as `keep`.
    Bool,
    /// True (false is the same as absent), as `only_program`.
    Flag,
    /// `"downloads"` or `"build"`.
    Cleanup,
    /// One line of text, at most 512 bytes.
    Text,
    /// Anything else: a set brings its own check.
    Other(Check),
}

/// Whose rights an operation runs with: the person's or the administrator's.
///
/// The last two name `place`: they are settled from the ask's `place` argument
/// before anything runs, because the same row is the person's for their own
/// software and the administrator's for everyone's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    /// The person's.
    Person,
    /// The administrator's; without them the answer is `needs-admin`.
    Root,
    /// The administrator's when they are at hand, else the person's.
    Best,
    /// `place` "me" is the person's; "everyone" needs the administrator's.
    MeOrRoot,
    /// `place` "me" is the person's; "everyone" is the administrator's when
    /// they are at hand, else the person's.
    MeOrBest,
}

/// How an operation answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// JSON, the command's own or the program's.
    Json,
    /// A file's text.
    Text,
    /// The command's JSON when it printed JSON, else its text.
    JsonOrText,
    /// A run: the helper answers with its id and the events are followed.
    Run {
        /// Where the command writes its events.
        events: EventSink,
        /// Whether Stop can reach it.
        stoppable: bool,
    },
}

/// Where software for everyone goes, and where the person's own does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Me,
    Everyone,
}

impl Place {
    /// True for `everyone`.
    pub fn everyone(self) -> bool {
        self == Place::Everyone
    }
}

/// The keep option of install, update and build: left as it is remembered, on,
/// or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keep {
    AsIs,
    On,
    Off,
}

// -------------------------------------------------------------------- an ask

/// What a program knows while it carries an ask out, beside the ask itself.
#[derive(Debug, Clone)]
pub struct Context {
    /// The program's name ([`Surface::program`]).
    pub program: &'static str,
    /// `--dev`: only then do the `PROGRAM_*` variables name anything.
    pub dev: bool,
    /// Who asks, as `run.json` keeps it.
    pub by: By,
    /// The store whose sources are read and changed ([`Surface::store`]).
    pub store: Option<&'static str>,
    /// The recipes the person was asked about, each with its `approval` of
    /// `recipe info --json` (not the recipe file's `sha256`): they become
    /// `--approve NAME=DIGEST`, and Recipe starts nothing when one of them,
    /// or a recipe it needs, has changed or is not named. Empty where nobody
    /// was asked.
    pub approvals: Vec<(String, String)>,
}

impl Context {
    pub fn new(surface: &Surface, dev: bool, by: By) -> Context {
        Context {
            program: surface.program,
            dev,
            by,
            store: surface.store,
            approvals: Vec::new(),
        }
    }

    /// What `--dev` names instead: the variable `NAME` of this program, as
    /// `RECMCP_RECIPE` for `RECIPE`.
    pub fn named(&self, name: &str) -> Option<PathBuf> {
        if !self.dev {
            return None;
        }
        let variable = format!("{}_{name}", self.program.to_uppercase());
        std::env::var_os(variable)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    }
}

impl Surface {
    /// The row of an operation, by the name that was asked for.
    pub fn find(&self, name: &str) -> Option<&'static Op> {
        self.sets
            .iter()
            .flat_map(|set| set.iter())
            .find(|op| op.name == name)
    }
}

/// The answer to a name that is in no set.
pub fn unknown(name: &str) -> Failure {
    bad_request(format!(
        "`{name}` is not one of the operations this program knows."
    ))
}

/// Whether an ask is for the administrator alone. The rows that are better
/// read with more rights ([`Who::Best`], [`Who::MeOrBest`]) are not.
pub fn needs_root(op: &Op, args: &Value) -> bool {
    match op.who {
        Who::Root => true,
        Who::MeOrRoot => args.get("place").and_then(Value::as_str) == Some("everyone"),
        Who::Person | Who::Best | Who::MeOrBest => false,
    }
}

/// The answer to such an ask where nobody can give those rights. `admin_at` is
/// where the person can ([`crate::mcp::Options::admin_at`]).
pub fn needs_admin(admin_at: Option<&str>) -> Failure {
    Failure::new(
        FailureKind::NeedsAdmin,
        match admin_at {
            Some(address) => format!(
                "This needs administrator access, which is never given through an agent. The person can do it: open {address}, turn on administrator access, and press it there."
            ),
            None => "This needs administrator access, which this program never has.".to_string(),
        },
    )
}

/// Check an ask and answer it: for the reads, in this process and with this
/// process's rights. A row that changes something is refused.
pub fn read(op: &'static Op, args: &Value, context: &Context) -> Result<Value, Failure> {
    if op.changes {
        return Err(bad_request(format!(
            "`{}` changes something, and this only reads.",
            op.name
        )));
    }
    match prepare(op, args, context)? {
        Prepared::Read(read) => read.read(),
        Prepared::Run(_) => Err(failed(format!(
            "`{}` only reads in the table but starts a run.",
            op.name
        ))),
    }
}

// ------------------------------------------------------------- one checked ask

/// One ask: its row, and its arguments after the checks.
pub struct Call {
    op: &'static Op,
    args: Map<String, Value>,
    by: By,
}

/// Check an ask against its row: every argument named by it must be one that
/// row takes, and each must hold what its [`Kind`] says. Nothing is run here.
pub fn check(op: &'static Op, args: &Value, by: By) -> Result<Call, Failure> {
    let given = match args {
        Value::Null => Map::new(),
        Value::Object(map) => map.clone(),
        _ => return Err(bad_request("the arguments must be one JSON object")),
    };
    for key in given.keys() {
        if !op.arguments.iter().any(|each| each.name == key) {
            return Err(bad_request(format!(
                "`{}` takes no argument `{key}`.",
                op.name
            )));
        }
    }
    let mut checked = Map::new();
    for argument in op.arguments {
        match given.get(argument.name) {
            None | Some(Value::Null) => {
                if argument.required {
                    return Err(bad_request(format!(
                        "`{}` needs `{}`.",
                        op.name, argument.name
                    )));
                }
            }
            Some(value) => {
                checked.insert(argument.name.to_string(), check_value(op, argument, value)?);
            }
        }
    }
    Ok(Call {
        op,
        args: checked,
        by,
    })
}

impl Call {
    pub fn name(&self) -> &'static str {
        self.op.name
    }

    pub fn place(&self) -> Place {
        if self.args.get("place").and_then(Value::as_str) == Some("everyone") {
            Place::Everyone
        } else {
            Place::Me
        }
    }

    pub fn text(&self, name: &str) -> Option<&str> {
        self.args.get(name).and_then(Value::as_str)
    }

    pub fn texts(&self, name: &str) -> Vec<&str> {
        self.args
            .get(name)
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }

    pub fn flag(&self, name: &str) -> bool {
        self.args
            .get(name)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// `keep`: true, false, or absent.
    pub fn keep(&self) -> Keep {
        match self.args.get("keep").and_then(Value::as_bool) {
            Some(true) => Keep::On,
            Some(false) => Keep::Off,
            None => Keep::AsIs,
        }
    }

    /// True or false, or None when it was not said.
    pub fn given(&self, name: &str) -> Option<bool> {
        self.args.get(name).and_then(Value::as_bool)
    }

    pub fn number(&self, name: &str) -> Option<u16> {
        self.args
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|number| u16::try_from(number).ok())
    }

    /// The checked arguments, as `run.json` keeps them.
    pub fn args(&self) -> Value {
        Value::Object(self.args.clone())
    }

    /// Who asked for it, as `run.json` keeps it.
    pub fn by(&self) -> By {
        self.by
    }
}

/// The answer to an argument that is not `what`.
pub fn wrong(op: &Op, argument: &Argument, what: &str) -> Failure {
    bad_request(format!(
        "`{}` needs `{}` to be {what}.",
        op.name, argument.name
    ))
}

fn check_value(op: &'static Op, argument: &Argument, value: &Value) -> Result<Value, Failure> {
    let wrong = |what: &str| wrong(op, argument, what);
    match argument.kind {
        Kind::Place => match value.as_str() {
            Some("me") => Ok(Value::String("me".into())),
            Some("everyone") => Ok(Value::String("everyone".into())),
            _ => Err(wrong("`me` or `everyone`")),
        },
        Kind::Names => {
            let list = value.as_array().ok_or_else(|| wrong("a list of names"))?;
            if list.len() > MOST_NAMES {
                return Err(bad_request(format!(
                    "`{}` takes at most {MOST_NAMES} names in one ask; {} came.",
                    op.name,
                    list.len()
                )));
            }
            let mut checked = Vec::with_capacity(list.len());
            for item in list {
                let text = item.as_str().ok_or_else(|| wrong("a list of names"))?;
                let name = qualified_name(text)
                    .ok_or_else(|| bad_request(format!("`{text}` is not a recipe name.")))?;
                checked.push(Value::String(name));
            }
            Ok(Value::Array(checked))
        }
        Kind::Name => {
            let text = value.as_str().ok_or_else(|| wrong("a name"))?;
            let name = qualified_name(text)
                .ok_or_else(|| bad_request(format!("`{text}` is not a name.")))?;
            Ok(Value::String(name))
        }
        Kind::Source => {
            let text = value.as_str().ok_or_else(|| wrong("a source name"))?;
            plain_name(text).ok_or_else(|| bad_request(format!("`{text}` is not a name.")))?;
            Ok(Value::String(text.to_string()))
        }
        Kind::Path => {
            let text = value.as_str().ok_or_else(|| wrong("a path"))?;
            if !path_like(text) {
                return Err(bad_request(format!("`{text}` is not a path.")));
            }
            Ok(Value::String(text.into()))
        }
        Kind::Address => {
            let text = value.as_str().ok_or_else(|| wrong("an address"))?;
            if !address(text) {
                return Err(bad_request(format!("`{text}` is not an address.")));
            }
            Ok(Value::String(text.into()))
        }
        Kind::Folder => {
            let text = value.as_str().ok_or_else(|| wrong("a folder"))?;
            if !folder(text) {
                return Err(bad_request(format!("`{text}` is not a folder.")));
            }
            Ok(Value::String(text.into()))
        }
        Kind::Bool => match value.as_bool() {
            Some(open) => Ok(Value::Bool(open)),
            None => Err(wrong("true or false")),
        },
        Kind::Flag => match value.as_bool() {
            Some(true) => Ok(Value::Bool(true)),
            Some(false) => Ok(Value::Bool(false)),
            None => Err(wrong("true or false")),
        },
        Kind::Cleanup => match value.as_str() {
            Some("downloads") => Ok(Value::String("downloads".into())),
            Some("build") => Ok(Value::String("build".into())),
            _ => Err(wrong("`downloads` or `build`")),
        },
        Kind::Text => {
            let text = value.as_str().ok_or_else(|| wrong("text"))?;
            if !readable(text, 512) {
                return Err(wrong("one line of text"));
            }
            Ok(Value::String(text.into()))
        }
        Kind::Other(check) => check(op, argument, value),
    }
}

/// The most names one ask may carry.
const MOST_NAMES: usize = 200;

/// A recipe name: `[a-z0-9._-]{1,128}`, optionally after `SOURCE:`.
pub fn qualified_name(text: &str) -> Option<String> {
    match text.split_once(':') {
        Some((source, name)) => {
            plain_name(source)?;
            plain_name(name)?;
            Some(text.to_string())
        }
        None => plain_name(text).map(|_| text.to_string()),
    }
}

/// `[a-z0-9._-]{1,128}`, and nothing that starts with `-`. A name made only of
/// dots (`.`, `..`) is a folder, not a name.
fn plain_name(text: &str) -> Option<()> {
    if text.is_empty()
        || text.len() > 128
        || text.starts_with('-')
        || text.bytes().all(|byte| byte == b'.')
    {
        return None;
    }
    text.bytes()
        .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte))
        .then_some(())
}

/// One line of text that a command may take as an argument: no control
/// characters and no more than `most` bytes.
pub fn readable(text: &str, most: usize) -> bool {
    text.len() <= most && !text.chars().any(char::is_control)
}

/// A path, whole or relative to what the command says. Only an option is kept
/// out of reach.
fn path_like(text: &str) -> bool {
    !text.is_empty() && text.len() <= 1024 && !text.starts_with('-') && readable(text, 1024)
}

/// An address a source is fetched from. It is one word on the command line.
fn address(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 2048
        && !text.starts_with('-')
        && readable(text, 2048)
        && !text
            .chars()
            .any(|character| character.is_whitespace() || character == '\u{7f}')
}

fn folder(text: &str) -> bool {
    text.starts_with('/') && folder_shape(text)
}

fn folder_shape(text: &str) -> bool {
    text.len() <= 1024 && readable(text, 1024) && !text.starts_with("-/")
}

// ----------------------------------------------------------------- what to do

/// What one checked ask comes to.
pub enum Prepared {
    /// Start it ([`crate::run`]); the answer is `{"run": id}`, and the run
    /// itself is what the page follows.
    Run(RunTask),
    /// Run its command here and read the answer.
    Read(Read),
}

/// Check an ask and work out what carries it out: the command line, in the
/// order the app gives the arguments, and how its answer is read.
///
/// For a row that changes something this is the last step before it happens.
/// Inside this library only `ask.rs` takes it, after the question.
pub fn prepare(op: &'static Op, args: &Value, context: &Context) -> Result<Prepared, Failure> {
    let call = check(op, args, context.by)?;
    let mut prepared = (op.build)(&call, context)?;
    if let Prepared::Read(read) = &mut prepared {
        read.changes = call.op.changes;
    }
    // The table says how a row answers. A row that says a run and names no
    // change, or the other way round, is a fault in its set.
    let run_in_table = matches!(call.op.answer, Answer::Run { .. });
    match (run_in_table, &prepared) {
        (true, Prepared::Run(_)) | (false, Prepared::Read(_)) => Ok(prepared),
        (true, Prepared::Read(_)) => Err(failed(format!(
            "`{}` is a run in the table but names no change.",
            call.op.name
        ))),
        (false, Prepared::Run(_)) => Err(failed(format!(
            "`{}` is not a run in the table but starts one.",
            call.op.name
        ))),
    }
}

/// A read: how its commands run, how their output becomes the answer, and
/// when to give up on it.
#[derive(Debug)]
pub struct Read {
    /// How long the whole answer is given, in seconds (60, or 300 for
    /// `recipe.upstream`). The limit is for all the commands of the answer
    /// together, not for each.
    pub seconds: u64,
    /// The operation changes something: [`Read::read`] refuses it, and only
    /// [`Read::carry_out_unasked`] does it. Set by [`prepare`] from the table.
    changes: bool,
    work: Work,
}

#[derive(Debug)]
enum Work {
    /// The commands of one ask, in order; the last one's output is the answer.
    Solo {
        reading: Single,
        commands: Vec<Vec<String>>,
    },
    /// The program's own answer, from commands and files.
    Own(Box<dyn Own>),
    /// A change that is only waited for, and never cut off.
    Lasting(Vec<String>),
}

/// An answer the program makes itself, where no one command gives it: the
/// commands it needs run through [`Ctx`], under the limit of the whole answer.
pub trait Own: std::fmt::Debug + Send + Sync {
    fn compose(&self, ctx: &Ctx) -> Result<Value, Failure>;

    /// The programs it starts, for root's helper, which looks at them before a
    /// change. An answer that is a change has to name them.
    fn programs(&self) -> Vec<&str> {
        Vec::new()
    }
}

/// What a JSON answer says about its own form, and which number this program
/// reads. The apps read these same fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Schema {
    /// `schema_version`, a whole number, and it must be this one, as in
    /// Recipe's answers.
    Version(u64),
    /// `schema`, a whole number, and it must be this one.
    Plain(u64),
}

impl Schema {
    fn field(self) -> &'static str {
        match self {
            Schema::Plain(_) => "schema",
            _ => "schema_version",
        }
    }
}

/// How one command's output becomes the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Single {
    /// JSON of the named schema.
    Json(Schema),
    /// The command's JSON when it printed a JSON object or list, whatever its
    /// schema, else its text.
    JsonOrText,
    /// The command changed something; the answer is `{}`.
    Nothing,
    /// `recipe info --json`, whose `path` names the file to answer.
    RecipeText,
}

impl Read {
    /// A read of one command.
    pub fn one(reading: Single, command: Vec<String>, limit: Duration) -> Read {
        Read {
            seconds: limit.as_secs(),
            changes: false,
            work: Work::Solo {
                reading,
                commands: vec![command],
            },
        }
    }

    /// A read of two commands, in order: the answer is the last one's, once
    /// both have run.
    pub fn two(reading: Single, first: Vec<String>, then: Vec<String>) -> Read {
        Read {
            seconds: READ_LIMIT.as_secs(),
            changes: false,
            work: Work::Solo {
                reading,
                commands: vec![first, then],
            },
        }
    }

    /// One of the program's own answers, which runs the commands it needs
    /// itself.
    pub fn own(own: impl Own + 'static) -> Read {
        Read {
            seconds: READ_LIMIT.as_secs(),
            changes: false,
            work: Work::Own(Box::new(own)),
        }
    }

    /// The same with a time limit of its own.
    pub fn own_within(own: impl Own + 'static, limit: Duration) -> Read {
        Read {
            seconds: limit.as_secs(),
            ..Read::own(own)
        }
    }

    /// A change of one command that goes on when the time is up, and whose own
    /// programs are left alone when it ends: OpenRC's `rc-service` is itself what
    /// stops a service, and `systemctl`, which only has it done, would be given up
    /// on while its job goes on. The answer is `{}`.
    pub fn lasting(command: Vec<String>, limit: Duration) -> Read {
        Read {
            seconds: limit.as_secs(),
            changes: false,
            work: Work::Lasting(command),
        }
    }

    /// The answer. The helper calls this and nothing else: every command of
    /// the read starts here, in `/`, under `LC_ALL=C`, with no standard input,
    /// in a process group of its own, and the limit covers them all, so that
    /// a refusal (exit 21), the class `permission` (exit 13) and a timeout
    /// carry the `kind` of [`Failure`].
    pub fn read(&self) -> Result<Value, Failure> {
        if self.changes {
            return Err(failed(
                "This operation changes something, so it is not a read. It is carried out only after a question.",
            ));
        }
        self.run_it(None)
    }

    #[cfg(feature = "system")]
    pub fn read_with_recab_lock(&self, lock: Option<&File>) -> Result<Value, Failure> {
        if self.changes {
            return Err(failed(
                "This operation changes something, so it is not a read. It is carried out only after a question.",
            ));
        }
        self.run_it(lock.map(AsRawFd::as_raw_fd))
    }

    /// Whether the operation changes something.
    pub fn changes(&self) -> bool {
        self.changes
    }

    /// Carry out a change that is not a run, with no question asked here.
    /// Only `ask::Allowed::carry_out` may call this (the question was asked and
    /// answered), recmcp's root helper under a grant, and recweb's, after its
    /// own question page. Nothing else may.
    pub fn carry_out_unasked(&self) -> Result<Value, Failure> {
        self.run_it(None)
    }

    #[cfg(feature = "system")]
    pub fn carry_out_with_recab_lock(&self, lock: Option<&File>) -> Result<Value, Failure> {
        self.run_it(lock.map(AsRawFd::as_raw_fd))
    }

    /// The same for whoever has to know when a [`Read::lasting`] has really
    /// ended: beside the answer, the command where it still goes on.
    pub fn carry_out_and_keep(&self) -> (Result<Value, Failure>, Option<Going>) {
        let Work::Lasting(command) = &self.work else {
            return (self.run_it(None), None);
        };
        let limit = Duration::from_secs(self.seconds.max(1));
        let mut going = match Going::start(command) {
            Ok(going) => going,
            Err(failure) => return (Err(failure), None),
        };
        let until = Instant::now() + limit;
        while Instant::now() < until {
            if let Some(answer) = going.ended() {
                return (answer, None);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let failure = failed(format!(
            "`{}` has not ended after {} seconds. It was not cut off and goes on by itself. The list of services (`system` with `part` `services`) says how it stands.",
            describe(command),
            limit.as_secs()
        ));
        (Err(failure.with_command(command)), Some(going))
    }

    /// The programs its commands start, for who has to look at them first; none
    /// where the answer is the program's own.
    pub fn programs(&self) -> Vec<&str> {
        match &self.work {
            Work::Solo { commands, .. } => commands
                .iter()
                .filter_map(|command| command.first())
                .map(String::as_str)
                .collect(),
            Work::Lasting(command) => command.first().map(String::as_str).into_iter().collect(),
            Work::Own(own) => own.programs(),
        }
    }

    fn run_it(&self, recab_lock_fd: Option<i32>) -> Result<Value, Failure> {
        let limit = Duration::from_secs(self.seconds.max(1));
        let ctx = Ctx {
            deadline: Instant::now() + limit,
            limit,
            recab_lock_fd,
        };
        match &self.work {
            Work::Solo { reading, commands } => {
                let mut last = None;
                for argv in commands {
                    last = Some(exec(argv, &ctx).map_err(Trouble::into_failure).and_then(
                        |out| {
                            if out.success() {
                                Ok(out)
                            } else {
                                Err(what_it_said(&out))
                            }
                        },
                    )?);
                }
                let out = last.ok_or_else(|| failed("there was nothing to run"))?;
                answer(*reading, &out.argv, &out.stdout)
            }
            Work::Own(own) => own.compose(&ctx),
            Work::Lasting(_) => {
                let (answer, going) = self.carry_out_and_keep();
                if let Some(mut going) = going {
                    // Nobody else takes note of its end.
                    std::thread::spawn(move || going.wait());
                }
                answer
            }
        }
    }
}

/// What the commands of one read share: when the answer must be there.
pub struct Ctx {
    deadline: Instant,
    limit: Duration,
    recab_lock_fd: Option<i32>,
}

impl Ctx {
    /// Whether the time of the whole answer is over.
    pub fn late(&self) -> bool {
        Instant::now() >= self.deadline
    }

    /// Run one command; a command that ends with a failure is an `Err` with
    /// its own words.
    pub fn run(&self, argv: &[&str]) -> Result<Out, Failure> {
        self.run_words(&words(argv))
    }

    pub fn run_words(&self, argv: &[String]) -> Result<Out, Failure> {
        let out = exec(argv, self).map_err(Trouble::into_failure)?;
        if out.success() {
            Ok(out)
        } else {
            Err(what_it_said(&out))
        }
    }

    /// Run one command and say what happened to it, whatever the exit status:
    /// for commands whose output counts although they ended with 1 (`df`), and
    /// for the ones whose absence is an answer.
    pub fn try_run(&self, argv: &[&str]) -> Result<Out, Trouble> {
        exec(&words(argv), self)
    }

    pub fn try_words(&self, argv: &[String]) -> Result<Out, Trouble> {
        exec(argv, self)
    }
}

fn words(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|word| (*word).to_string()).collect()
}

/// Why a command did not give an `Out`.
pub enum Trouble {
    /// The program is not there.
    Missing(Failure),
    /// It could not be started, was waited on in vain, wrote too much or ran
    /// out of time.
    Other(Failure),
}

impl Trouble {
    pub fn into_failure(self) -> Failure {
        match self {
            Trouble::Missing(failure) | Trouble::Other(failure) => failure,
        }
    }
}

/// The command's own words, one line, or a text until its end.
fn answer(reading: Single, argv: &[String], stdout: &str) -> Result<Value, Failure> {
    match reading {
        Single::Json(schema) => json_answer(argv, stdout, schema),
        Single::JsonOrText => match serde_json::from_str::<Value>(stdout.trim()) {
            Ok(value) if value.is_object() || value.is_array() => Ok(value),
            _ => Ok(Value::String(stdout.to_string())),
        },
        Single::Nothing => Ok(Value::Object(Map::new())),
        Single::RecipeText => recipe::file_behind_info(argv, stdout),
    }
}

/// A command's JSON answer, checked as the apps check it: what is not JSON
/// and what is JSON of another schema than this program reads, or of none
/// where one is expected, are errors that say what came.
fn json_answer(argv: &[String], stdout: &str, schema: Schema) -> Result<Value, Failure> {
    let text = stdout.trim();
    let value: Value = serde_json::from_str(text).map_err(|_| {
        let said = tail(text);
        let words = describe(argv);
        failed(match said {
            Some(said) if !said.is_empty() => format!(
                "`{words}` gave no answer this program can read: {}",
                first_line(&said)
            ),
            _ => format!("`{words}` gave no answer this program can read."),
        })
        .with_command(argv)
    })?;
    check_schema(&value, schema, "answered")
        .map_err(|problem| failed(format!("`{}` {problem}", describe(argv))).with_command(argv))?;
    Ok(value)
}

/// Check an answer's schema: the sentence completes "`command` …", or "The
/// file … …", and `verb` is what the thing did ("answered", "says").
pub fn check_schema(value: &Value, schema: Schema, verb: &str) -> Result<(), String> {
    let Some(object) = value.as_object() else {
        return Err(format!(
            "{verb} something that is not a JSON object, which this program cannot read."
        ));
    };
    let field = schema.field();
    let found = object.get(field);
    match schema {
        Schema::Version(expected) | Schema::Plain(expected) => match found {
            None => Err(format!(
                "{verb} with no `{field}`; this program reads `{field}` {expected}."
            )),
            Some(number) => match number.as_u64() {
                Some(got) if got == expected => Ok(()),
                Some(got) => Err(format!(
                    "{verb} in a form this program does not know (`{field}` {got}; it reads `{field}` {expected})."
                )),
                None => Err(format!(
                    "{verb} with `{field}` {}, which is not a whole number; this program reads `{field}` {expected}.",
                    shown_value(number)
                )),
            },
        },
    }
}

/// A JSON value for a sentence, short.
fn shown_value(value: &Value) -> String {
    let text = value.to_string();
    if text.len() > 60 {
        let mut end = 60;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &text[..end])
    } else {
        text
    }
}

// ---------------------------------------------------------------- the programs

/// Where the system's programs are looked for, in this order: the places the
/// apps look, and nowhere else (no `PATH`, which this process inherits).
const PROGRAM_FOLDERS: &[&str] = &[
    "/usr/bin",
    "/usr/sbin",
    "/bin",
    "/sbin",
    "/usr/local/bin",
    "/usr/local/sbin",
];

/// The absolute path of a system program: the first of [`PROGRAM_FOLDERS`]
/// that has it. When none has, the first path, so that the failure names it.
pub fn tool(name: &str) -> String {
    PROGRAM_FOLDERS
        .iter()
        .map(|folder| format!("{folder}/{name}"))
        .find(|path| std::path::Path::new(path).exists())
        .unwrap_or_else(|| format!("{}/{name}", PROGRAM_FOLDERS[0]))
}

// ------------------------------------------------------------------- running

/// The limit of a read.
pub const READ_LIMIT: Duration = Duration::from_secs(60);

/// `recipe.upstream` goes to the network, and recab's comparisons read both
/// roots: they take longer.
pub const UPSTREAM_LIMIT: Duration = Duration::from_secs(300);

/// One command that ended.
pub struct Out {
    pub argv: Vec<String>,
    /// The exit status; -1 when a signal ended it.
    pub code: i32,
    /// The signal that ended it, when one did.
    pub signal: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Out {
    pub fn success(&self) -> bool {
        self.code == 0 && self.signal.is_none()
    }
}

/// Run one command and report how it ended.
///
/// It starts in `/` (so that a file in some current folder is not taken for a
/// program or a recipe), under `LC_ALL=C`, with no standard input, in a
/// process group of its own. Giving up, because the answer's time is out or
/// because it wrote too much, kills the whole group: a program the command
/// started would otherwise keep the pipes open and the read would never end.
/// Standard output is read up to 16 MiB: more is an error at once. Standard
/// error is read up to 64 KiB and the rest is thrown away, the command goes
/// on.
fn exec(argv: &[String], ctx: &Ctx) -> Result<Out, Trouble> {
    let Some((program, arguments)) = argv.split_first() else {
        return Err(Trouble::Other(failed("there is no command to run")));
    };
    let mut command = Command::new(program);
    command
        .args(arguments)
        .current_dir("/")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    if let Some(fd) = ctx.recab_lock_fd {
        const PASSED_FD: libc::c_int = 9;
        command.env("RECAB_LOCK_FD", PASSED_FD.to_string());
        // SAFETY: dup2 and fcntl are async-signal-safe, as pre_exec needs.
        unsafe {
            command.pre_exec(move || {
                if fd != PASSED_FD && libc::dup2(fd, PASSED_FD) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let flags = libc::fcntl(PASSED_FD, libc::F_GETFD);
                if flags < 0
                    || libc::fcntl(PASSED_FD, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    let mut child = command.spawn()
        .map_err(|error| {
            let failure = failed(format!(
                "`{}` could not be started: {error}",
                describe(argv)
            ))
            .with_command(argv);
            if error.kind() == std::io::ErrorKind::NotFound {
                Trouble::Missing(failure)
            } else {
                Trouble::Other(failure)
            }
        })?;
    let group = child.id() as i32;
    let stdout = child.stdout.take().expect("standard output is piped");
    let stderr = child.stderr.take().expect("standard error is piped");
    let out_fd = stdout.as_raw_fd();
    let err_fd = stderr.as_raw_fd();
    for fd in [out_fd, err_fd] {
        // `read` below only takes what is there when `poll` said so.
        unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) };
    }
    let mut output = Vec::new();
    let mut errors = Vec::new();
    let mut out_open = true;
    let mut err_open = true;
    let mut status = None;
    let mut ended = None;
    let mut timed_out = false;
    let mut too_big = false;
    let mut waited = None;
    loop {
        if status.is_none() && waited.is_none() {
            match child.try_wait() {
                Ok(Some(exit)) => {
                    status = Some(exit);
                    ended = Some(Instant::now());
                }
                Ok(None) => {}
                Err(error) => waited = Some(error),
            }
        }
        if waited.is_some() {
            break;
        }
        if let Some(at) = ended {
            // Everything the command wrote before it ended, then no more.
            if (!out_open && !err_open) || at.elapsed() > GRACE {
                break;
            }
        }
        if Instant::now() >= ctx.deadline {
            timed_out = status.is_none();
            if timed_out {
                break;
            }
        }
        let mut polls = [
            libc::pollfd {
                fd: if out_open { out_fd } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if err_open { err_fd } else { -1 },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let ready = unsafe { libc::poll(polls.as_mut_ptr(), 2, POLL_MILLIS) };
        if ready > 0 {
            if polls[0].revents != 0 {
                match drain(out_fd, &mut output, STDOUT_CAP, false) {
                    Drain::Open => {}
                    Drain::Closed => out_open = false,
                    Drain::Over => {
                        too_big = true;
                        break;
                    }
                }
            }
            if polls[1].revents != 0 {
                if let Drain::Closed | Drain::Over = drain(err_fd, &mut errors, STDERR_CAP, true) {
                    err_open = false;
                }
            }
        }
    }
    let leftovers = ended.is_some() && (out_open || err_open);
    if timed_out || too_big || waited.is_some() || leftovers {
        // The whole group: a program the command started holds the pipes.
        unsafe { libc::kill(-group, libc::SIGKILL) };
        if status.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    if let Some(error) = waited {
        return Err(Trouble::Other(
            failed(format!(
                "`{}` could not be waited for: {error}",
                describe(argv)
            ))
            .with_command(argv),
        ));
    }
    if too_big {
        return Err(Trouble::Other(
            failed(format!(
                "`{}` wrote more than {} MiB, which this program does not take.",
                describe(argv),
                STDOUT_CAP / (1024 * 1024)
            ))
            .with_command(argv),
        ));
    }
    if timed_out {
        return Err(Trouble::Other(
            failed(no_answer(argv, ctx.limit)).with_command(argv),
        ));
    }
    let status = status.expect("a status when it did not time out");
    Ok(Out {
        argv: argv.to_vec(),
        code: status.code().unwrap_or(-1),
        signal: status.signal(),
        stdout: String::from_utf8_lossy(&output).into_owned(),
        stderr: String::from_utf8_lossy(&errors).into_owned(),
    })
}

/// A command of [`Read::lasting`] that has started.
///
/// What it says goes into memory and not into a pipe: a program that it leaves
/// behind has the same output, and would end at the first word that nobody
/// reads. The memory has a size of its own that nobody can go beyond.
pub struct Going {
    command: Vec<String>,
    child: Child,
    said: File,
}

impl Going {
    fn start(command: &[String]) -> Result<Going, Failure> {
        let not = |error: std::io::Error| {
            failed(format!(
                "`{}` could not be started: {error}",
                describe(command)
            ))
            .with_command(command)
        };
        let (program, arguments) = command
            .split_first()
            .ok_or_else(|| failed("there is no command to run"))?;
        let said = unsafe {
            let flags = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
            match libc::memfd_create(c"said".as_ptr(), flags) {
                -1 => Err(std::io::Error::last_os_error()),
                fd => Ok(File::from_raw_fd(fd)),
            }
        }
        .map_err(not)?;
        said.set_len(STDERR_CAP as u64).map_err(not)?;
        let sealed = unsafe {
            libc::fcntl(
                said.as_raw_fd(),
                libc::F_ADD_SEALS,
                libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL,
            )
        };
        if sealed != 0 {
            return Err(not(std::io::Error::last_os_error()));
        }
        let child = Command::new(program)
            .args(arguments)
            .current_dir("/")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(said.try_clone().map_err(not)?)
            .stderr(said.try_clone().map_err(not)?)
            .process_group(0)
            .spawn()
            .map_err(not)?;
        Ok(Going {
            command: command.to_vec(),
            child,
            said,
        })
    }

    /// The command, for showing.
    pub fn command(&self) -> String {
        describe(&self.command)
    }

    /// How it ended, once it has.
    fn ended(&mut self) -> Option<Result<Value, Failure>> {
        match self.child.try_wait() {
            Ok(None) => None,
            Ok(Some(status)) => Some(self.answer(status)),
            Err(error) => Some(Err(self.lost(error))),
        }
    }

    /// Wait for its end, however long that takes.
    pub fn wait(&mut self) -> Result<Value, Failure> {
        match self.child.wait() {
            Ok(status) => self.answer(status),
            Err(error) => Err(self.lost(error)),
        }
    }

    fn lost(&self, error: std::io::Error) -> Failure {
        failed(format!(
            "`{}` could not be waited for: {error}",
            self.command()
        ))
        .with_command(&self.command)
    }

    fn answer(&self, status: ExitStatus) -> Result<Value, Failure> {
        let mut said = vec![0u8; STDERR_CAP];
        let read = self.said.read_at(&mut said, 0).unwrap_or(0);
        said.truncate(read);
        // What was not written is zero.
        said.truncate(
            said.iter()
                .rposition(|byte| *byte != 0)
                .map_or(0, |at| at + 1),
        );
        let out = Out {
            argv: self.command.clone(),
            code: status.code().unwrap_or(-1),
            signal: status.signal(),
            stdout: String::new(),
            stderr: String::from_utf8_lossy(&said).into_owned(),
        };
        if out.success() {
            Ok(Value::Object(Map::new()))
        } else {
            Err(what_it_said(&out))
        }
    }
}

/// Standard output is read up to this much and no more: a command that writes
/// more is killed. Standard error is kept up to [`STDERR_CAP`]; what follows
/// is read and thrown away.
const STDOUT_CAP: usize = 16 * 1024 * 1024;
const STDERR_CAP: usize = 64 * 1024;
/// How long `poll` waits before the child is looked at again, in milliseconds.
const POLL_MILLIS: i32 = 20;
/// How long the pipes are still read after the command has ended, when a
/// program it started holds them.
const GRACE: Duration = Duration::from_millis(200);
/// The most one call of [`drain`] takes before the deadline is looked at again.
const DRAIN_AT_MOST: usize = 1024 * 1024;

enum Drain {
    /// Nothing more for now.
    Open,
    /// The command closed it.
    Closed,
    /// More than the cap, and the cap is a limit.
    Over,
}

/// Take what the pipe has. With `discard`, what does not fit under `cap` is
/// read and dropped; without, it is [`Drain::Over`].
fn drain(fd: i32, into: &mut Vec<u8>, cap: usize, discard: bool) -> Drain {
    let mut buffer = [0u8; 16 * 1024];
    let mut taken = 0;
    loop {
        let read =
            unsafe { libc::read(fd, buffer.as_mut_ptr().cast::<libc::c_void>(), buffer.len()) };
        if read > 0 {
            let read = read as usize;
            let room = cap.saturating_sub(into.len());
            if read > room && !discard {
                return Drain::Over;
            }
            into.extend_from_slice(&buffer[..read.min(room)]);
            taken += read;
            if taken >= DRAIN_AT_MOST {
                return Drain::Open;
            }
            continue;
        }
        if read == 0 {
            return Drain::Closed;
        }
        let error = std::io::Error::last_os_error();
        match error.kind() {
            std::io::ErrorKind::Interrupted => continue,
            std::io::ErrorKind::WouldBlock => return Drain::Open,
            _ => return Drain::Closed,
        }
    }
}

/// The sentence `RecipeClient::query` gives when a read does not answer.
fn no_answer(argv: &[String], limit: Duration) -> String {
    let seconds = limit.as_secs();
    format!(
        "`{}` gave no answer in {seconds} seconds. It may be waiting for another Recipe run to finish, or for a slow disk or network. Try again, or run the same command in a terminal to see where it waits.",
        describe(argv)
    )
}

/// The error payload a command prints on standard error with `--json`: the
/// whole text when it is one JSON object, else the last line that is one, else
/// the last JSON object that runs to the end (a warning may come before it).
fn error_payload(errors: &str) -> Option<Map<String, Value>> {
    let text = errors.trim();
    let object = |text: &str| match serde_json::from_str::<Value>(text.trim()) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    };
    if let Some(map) = object(text) {
        return Some(map);
    }
    for line in text.lines().rev() {
        if line.trim_start().starts_with('{') {
            if let Some(map) = object(line) {
                return Some(map);
            }
        }
    }
    // A payload over several lines: from a line that opens with `{` to the end.
    let mut starts: Vec<usize> = text.match_indices("\n{").map(|(at, _)| at + 1).collect();
    starts.reverse();
    starts.into_iter().find_map(|start| object(&text[start..]))
}

/// Why a command that failed did: its own words whenever it has any. Kinds:
/// exit 21 is `refused`; exit 13, or the class `permission` in its error
/// payload, is `needs-admin` (the password question); everything else is
/// `failed`.
pub fn what_it_said(out: &Out) -> Failure {
    if let Some(signal) = out.signal {
        return Failure {
            kind: FailureKind::Failed,
            text: format!("`{}` was ended by signal {signal}.", describe(&out.argv)),
            command: Some(describe(&out.argv)),
            code: None,
        };
    }
    let mut kind = match out.code {
        21 => FailureKind::Refused,
        13 => FailureKind::NeedsAdmin,
        _ => FailureKind::Failed,
    };
    let mut text = String::new();
    if let Some(payload) = error_payload(&out.stderr) {
        let class = payload.get("class").and_then(Value::as_str).or_else(|| {
            payload
                .get("failure")
                .and_then(|failure| failure.get("class"))
                .and_then(Value::as_str)
        });
        if let Some(message) = payload.get("message").and_then(Value::as_str) {
            text = message.to_string();
        }
        if class == Some("permission") || payload.get("code").and_then(Value::as_u64) == Some(13) {
            kind = FailureKind::NeedsAdmin;
        }
    }
    if text.is_empty() {
        text = tail(&out.stderr)
            .or_else(|| tail(&out.stdout))
            .unwrap_or_else(|| {
                format!(
                    "`{}` ended with exit code {}",
                    describe(&out.argv),
                    out.code
                )
            });
    }
    Failure {
        kind,
        text,
        command: Some(describe(&out.argv)),
        code: Some(out.code),
    }
}

/// What the command line looks like on one line, for showing and for
/// `run.json`.
pub fn describe(argv: &[String]) -> String {
    argv.iter()
        .map(|word| {
            if word.is_empty() || word.chars().any(|character| character.is_whitespace()) {
                format!("'{word}'")
            } else {
                word.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The longest text a failure carries, from its end, where the reason is.
const TAIL_BYTES: usize = 8000;

pub fn tail(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= TAIL_BYTES {
        return Some(trimmed.to_string());
    }
    let mut start = trimmed.len() - TAIL_BYTES;
    while !trimmed.is_char_boundary(start) {
        start += 1;
    }
    Some(format!("…{}", &trimmed[start..]))
}

fn first_line(text: &str) -> String {
    text.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim()
        .to_string()
}

/// The biggest file a read takes: what is read whole is small.
pub const FILE_LIMIT: u64 = 1024 * 1024;

/// A regular file's bytes, at most [`FILE_LIMIT`]. It is opened without
/// blocking (a FIFO would otherwise stop the program), a symbolic link is
/// followed, and what it leads to must be a regular file.
pub fn read_regular(path: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC)
        .open(path)
        .map_err(|error| error.to_string())?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    if !metadata.is_file() {
        return Err("it is not a regular file".to_string());
    }
    if metadata.len() > FILE_LIMIT {
        return Err(format!(
            "it is larger than {} MiB",
            FILE_LIMIT / (1024 * 1024)
        ));
    }
    let mut bytes = Vec::new();
    file.take(FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(format!(
            "it is larger than {} MiB",
            FILE_LIMIT / (1024 * 1024)
        ));
    }
    Ok(bytes)
}

// ------------------------------------------------------------------- failures

pub fn bad_request(text: impl Into<String>) -> Failure {
    Failure::new(FailureKind::BadRequest, text)
}

pub fn failed(text: impl Into<String>) -> Failure {
    Failure::new(FailureKind::Failed, text)
}

impl Failure {
    pub fn with_command(mut self, argv: &[String]) -> Self {
        self.command = Some(describe(argv));
        self
    }
}
