//! The protocol: one JSON-RPC message per line on standard input and output.

use crate::Surface;

/// What the command line says.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Refuse every change the person cannot be asked about.
    pub strict: bool,
    /// The variables of the environment that everything here gets.
    pub pass_env: Vec<String>,
    /// Other programs from `PROGRAM_*` variables.
    pub dev: bool,
    /// Where the person can give administrator access themselves, as an
    /// address to open. None where nobody can.
    pub admin_at: Option<String>,
}

/// The host of one request: its protocol version, what it can ask, what it
/// answered, and the connection it came on. Only `mcp.rs` and `ask.rs` look
/// inside.
#[derive(Debug, Default)]
pub struct Host {}

impl Host {
    /// Whether the host took the call back. It ends a wait or a read, never a
    /// run.
    pub fn cancelled(&self) -> bool {
        false
    }
}

/// Serve `surface` until standard input ends. Runs go on.
pub fn serve(surface: Surface, _options: Options) -> anyhow::Result<()> {
    anyhow::bail!(
        "{} cannot speak MCP yet: the protocol is not built (brief 3)",
        surface.program
    )
}
