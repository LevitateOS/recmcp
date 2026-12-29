//! recmcp in a container: Recipe's operations and the container's, for an
//! agent in a chat and for the person beside it.
//!
//! Built with the feature `system` it is for a full system instead: recab's
//! and the system's operations in place of the container's, and the grant that
//! lets an agent change that system (`allow`, `root-helper`).

use clap::{Parser, Subcommand};
#[cfg(feature = "system")]
use recmcp::{connect, events, grant, helper};
use recmcp::{account, mcp, messages, ops, run, web, Surface};

static SURFACE: Surface = Surface {
    program: "recmcp",
    version: env!("CARGO_PKG_VERSION"),
    sets: &[
        ops::recipe::OPS,
        ops::recipe::OWN_SOURCES,
        #[cfg(not(feature = "system"))]
        ops::container::OPS,
        #[cfg(feature = "system")]
        ops::recab::OPS,
        #[cfg(feature = "system")]
        ops::system::OPS,
        #[cfg(feature = "system")]
        ops::system::PUT_RECIPE,
        #[cfg(feature = "system")]
        ops::journal::OPS,
        #[cfg(feature = "system")]
        ops::firewalld::OPS,
        #[cfg(feature = "system")]
        ops::kde::OPS,
    ],
    files: &[],
    store: None,
};

#[cfg(not(feature = "system"))]
const ABOUT: &str =
    "Software for this container, for an agent in a chat: speaks MCP on standard input and output";
#[cfg(feature = "system")]
const ABOUT: &str =
    "This system and its software, for an agent in a chat: speaks MCP on standard input and output";

#[derive(Parser)]
#[command(name = "recmcp", version, about = ABOUT)]
struct Cli {
    /// Refuse every change the person cannot be asked about, instead of
    /// trusting the host's own question.
    #[arg(long)]
    strict: bool,

    /// Leave the question to the chat program: for one that cannot show
    /// recmcp's, and asks before a tool itself.
    #[arg(long, conflicts_with = "strict")]
    host_asks: bool,

    /// Pass this variable of the environment on to everything that runs.
    #[arg(long, value_name = "NAME")]
    pass_env: Vec<String>,

    /// Outside a container: stay the account this is, and take other programs
    /// from RECMCP_* variables.
    #[arg(long)]
    dev: bool,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// One change: reads its task on standard input, makes its folder and detaches.
    Run,

    /// What your agent may change in this system: give it, list it, take it back.
    #[cfg(feature = "system")]
    Allow(grant::Asked),

    /// Put this server in the settings of the agent programs of this account, or take it out.
    #[cfg(feature = "system")]
    Connect(connect::Asked),

    /// Messages from your agent to you, away from the chat: set them up, or turn them off.
    Messages(messages::Asked),

    /// What happens on this computer, one JSON line each, until standard input closes. recagent runs it.
    Events,

    /// Send the message on standard input to the person of an account. recagent runs it, as root.
    Tell {
        /// The account, by name or number.
        #[arg(long, value_name = "NAME")]
        user: String,
    },

    /// One request with root's rights, within what `allow` gave. recmcp starts it itself, through sudo or doas.
    #[cfg(feature = "system")]
    #[command(hide = true)]
    RootHelper {
        /// The account that asked. Only recmcp says it, to the process it starts apart from the caller.
        account: Option<u32>,
    },

    /// One recipe into the system's own recipe folder. Root's helper runs it for `recipes.put`.
    #[cfg(feature = "system")]
    #[command(hide = true)]
    PutRecipe { name: String, text: String },

    /// Manage journald retention, per-service rate limits or vacuum archived files. Root's helper runs it for `logs.change`.
    #[cfg(feature = "system")]
    #[command(hide = true)]
    LogsChange {
        #[arg(long)]
        action: String,
        #[arg(long)]
        size: Option<String>,
        #[arg(long)]
        days: Option<u64>,
        #[arg(long)]
        service: Option<String>,
        #[arg(long)]
        lines: Option<u64>,
        #[arg(long)]
        why: String,
    },

    /// Print the document of the pages, or what is wrong with their files.
    #[command(hide = true)]
    View,
}

fn main() -> anyhow::Result<()> {
    // Before anything else, for every process of this program.
    account::keep_to_itself()?;
    let cli = Cli::parse();
    recmcp::remember_program()?;
    match cli.command {
        Some(Command::Run) => run::main(run::Whose::default()),
        #[cfg(feature = "system")]
        Some(Command::Allow(asked)) => grant::allow(asked),
        #[cfg(feature = "system")]
        Some(Command::Connect(asked)) => connect::main(asked),
        Some(Command::Messages(asked)) => messages::main(asked),
        #[cfg(feature = "system")]
        Some(Command::Events) => events::print(&SURFACE, cli.dev),
        #[cfg(not(feature = "system"))]
        Some(Command::Events) => recmcp::disks::print(),
        Some(Command::Tell { user }) => match messages::tell_for(&user) {
            Ok(()) => Ok(()),
            Err(messages::Untold::NotSetUp(why)) => {
                eprintln!("{why}");
                std::process::exit(3);
            }
            Err(messages::Untold::Failed(why)) => {
                eprintln!("{why}");
                std::process::exit(1);
            }
        },
        #[cfg(feature = "system")]
        Some(Command::RootHelper { account }) => helper::main(account),
        #[cfg(feature = "system")]
        Some(Command::PutRecipe { name, text }) => helper::put_recipe(&name, &text),
        #[cfg(feature = "system")]
        Some(Command::LogsChange {
            action,
            size,
            days,
            service,
            lines,
            why,
        }) => ops::journal::apply_change(
            &action,
            size.as_deref(),
            days,
            service.as_deref(),
            lines,
            &why,
        ),
        Some(Command::View) => {
            let document = web::document(&SURFACE).map_err(anyhow::Error::msg)?;
            print!("{document}");
            Ok(())
        }
        None => {
            #[cfg(not(feature = "system"))]
            if account::euid() == 0 && !cli.dev {
                account::become_account(account::CONTAINERS)?;
            }
            #[cfg(feature = "system")]
            if account::euid() == 0 {
                anyhow::bail!("recmcp does not serve an agent as root. Start it as the account whose agent it is; `{}` is how that agent may change the system.", grant::this_as_admin(&format!("allow {}", grant::least())));
            }
            #[cfg(feature = "system")]
            recmcp::remember_connection();
            #[cfg(feature = "system")]
            recmcp::remember_desktop();
            #[cfg(feature = "system")]
            if cli.dev {
                recmcp::remember_stand_ins();
            }
            mcp::serve_with(
                SURFACE,
                mcp::Options {
                    strict: cli.strict,
                    pass_env: cli.pass_env,
                    dev: cli.dev,
                    admin_at: None,
                },
                cli.host_asks,
            )
        }
    }
}
