//! recmcp in a container: Recipe's operations and the container's, for an
//! agent in a chat and for the person beside it.
//!
//! Built with the feature `system` it is for a full system instead: recab's
//! and the system's operations in place of the container's, and the grant that
//! lets an agent change that system (`allow`, `root-helper`).

use clap::{Parser, Subcommand};
#[cfg(feature = "system")]
use recmcp::{connect, grant, helper};
use recmcp::{account, mcp, ops, run, web, Surface};

/// The container's ordinary account: whose software this is, and who runs
/// everything here.
#[cfg(not(feature = "system"))]
const ACCOUNT: &str = "acorn";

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

    /// One request with root's rights, within what `allow` gave. recmcp starts it itself, through sudo.
    #[cfg(feature = "system")]
    #[command(hide = true)]
    RootHelper {
        /// The account that asked. Only recmcp says it, in the unit it starts.
        account: Option<u32>,
    },

    /// One recipe into the system's own recipe folder. Root's helper runs it for `recipes.put`.
    #[cfg(feature = "system")]
    #[command(hide = true)]
    PutRecipe { name: String, text: String },

    /// How sshd lets people sign in. Root's helper runs it for `ssh.logins`.
    #[cfg(feature = "system")]
    #[command(hide = true)]
    PutSshLogins { passwords: String, root: String },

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
        #[cfg(feature = "system")]
        Some(Command::RootHelper { account }) => helper::main(account),
        #[cfg(feature = "system")]
        Some(Command::PutRecipe { name, text }) => helper::put_recipe(&name, &text),
        #[cfg(feature = "system")]
        Some(Command::PutSshLogins { passwords, root }) => {
            helper::put_ssh_logins(&passwords, &root)
        }
        Some(Command::View) => {
            let document = web::document(&SURFACE).map_err(anyhow::Error::msg)?;
            print!("{document}");
            Ok(())
        }
        None => {
            #[cfg(not(feature = "system"))]
            if account::euid() == 0 && !cli.dev {
                account::become_account(ACCOUNT)?;
            }
            #[cfg(feature = "system")]
            if account::euid() == 0 {
                anyhow::bail!("recmcp does not serve an agent as root. Start it without sudo, as the account whose agent it is; `sudo recmcp allow {}` is how that agent may change the system.", grant::least());
            }
            #[cfg(feature = "system")]
            recmcp::remember_connection();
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
