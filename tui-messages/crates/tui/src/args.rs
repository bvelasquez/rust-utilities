use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "tm", about = "TUI client for tmd iMessage sync")]
pub struct Cli {
    #[arg(long, global = true, help = "Emit JSON on stdout")]
    pub json: bool,

    #[command(subcommand)]
    pub cmd: Option<Command>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Pair or connect to a tmd host.
    Connect(ConnectArgs),
    /// Client-side health checks.
    Doctor,
    /// List chats.
    Chats(ChatsArgs),
    /// Message history for a chat.
    History(HistoryArgs),
    /// Send a message.
    Send(SendArgs),
    /// Query server capabilities.
    Capabilities,
    /// Show config path and redacted values.
    Config,
    /// Show AI-extracted facts for a chat.
    Facts(FactsArgs),
}

#[derive(Args)]
pub struct FactsArgs {
    /// Chat GUID or name fragment (required unless `--open`).
    pub chat: Option<String>,

    /// Use the chat last opened in the TUI.
    #[arg(long)]
    pub open: bool,
}

#[derive(Args)]
pub struct ConnectArgs {
    /// `tm://` link or host[:port].
    pub target: Option<String>,

    #[arg(long)]
    pub code: Option<String>,

    #[arg(long, help = "This device name")]
    pub name: Option<String>,
}

#[derive(Args)]
pub struct ChatsArgs {
    #[arg(long, default_value_t = 50)]
    pub limit: u32,
}

#[derive(Args)]
pub struct HistoryArgs {
    /// Chat GUID or name fragment.
    pub chat: String,

    #[arg(long, default_value_t = 50)]
    pub limit: u32,
}

#[derive(Args)]
pub struct SendArgs {
    #[arg(long)]
    pub chat: Option<String>,

    #[arg(long)]
    pub to: Option<String>,

    /// Message text (read stdin if omitted).
    pub text: Option<String>,

    #[arg(long)]
    pub no_wait: bool,
}
