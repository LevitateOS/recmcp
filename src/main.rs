//! recmcp in a container: Recipe's operations and the container's, for an
//! agent in a chat and for the person beside it.

use clap::{Parser, Subcommand};
use recmcp::{account, mcp, ops, run, web, Surface};

/// The container's ordinary account: whose software this is, and who runs
/// everything here.
const ACCOUNT: &str = "acorn";

static SURFACE: Surface = Surface {
    program: "recmcp",
    version: env!("CARGO_PKG_VERSION"),
    sets: &[
        ops::recipe::OPS,
        ops::recipe::OWN_SOURCES,
        ops::container::OPS,
    ],
    files: &[],
    store: None,
};

#[derive(Parser)]
#[command(
    name = "recmcp",
    version,
    about = "Software for this container, for an agent in a chat: speaks MCP on standard input and output"
)]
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
        Some(Command::View) => {
            let document = web::document(&SURFACE).map_err(anyhow::Error::msg)?;
            print!("{document}");
            Ok(())
        }
        None => {
            if account::euid() == 0 && !cli.dev {
                account::become_account(ACCOUNT)?;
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
