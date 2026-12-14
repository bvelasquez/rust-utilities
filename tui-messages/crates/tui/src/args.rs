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
    /// Search messages across chats.
    Search(SearchArgs),
    /// Send a message.
    Send(SendArgs),
    /// Query server capabilities.
    Capabilities,
    /// Agent cookbook (`GET /v1/help`, offline fallback when unreachable).
    Help,
    /// Show config path and redacted values.
    Config,
    /// Show AI-extracted facts for a chat.
    Facts(FactsArgs),
    /// Manual noise marks (list / add / remove).
    Noise {
        #[command(subcommand)]
        cmd: NoiseCmd,
    },
    /// Saved messages (list / add / remove).
    Save {
        #[command(subcommand)]
        cmd: SaveCmd,
    },
    /// Message-linked todos (list / add / done / remove).
    Todo {
        #[command(subcommand)]
        cmd: TodoCmd,
    },
    /// Reminders (list / add / due / dismiss).
    Remind {
        #[command(subcommand)]
        cmd: RemindCmd,
    },
    /// Server-synced spam and blocked contacts.
    Marks {
        #[command(subcommand)]
        cmd: MarksCmd,
    },
    /// Local messaging voice profile (show / overrides / mining).
    Tone {
        #[command(subcommand)]
        cmd: Option<ToneCmd>,
    },
    /// Local audit log (agent pending / approve / reject).
    Audit(AuditArgs),
}

#[derive(Args)]
pub struct AuditArgs {
    /// Maximum entries to return (newest retained, chronological output).
    #[arg(long, default_value_t = 50)]
    pub limit: u32,
}

#[derive(Subcommand)]
pub enum ToneCmd {
    /// Show mined + override tone dimensions.
    Show,
    /// Set a manual override (`formality`, `length`, `emoji`, …).
    Set { key: String, value: String },
    /// Clear all manual overrides.
    Clear,
    /// Stop learning from sent messages.
    Pause,
    /// Resume learning from sent messages.
    Resume,
    /// Mine recent outbound texts from the local sync cache into the profile.
    Backfill {
        /// Max new samples to add (default 40, capped at 40).
        #[arg(long, default_value_t = 40)]
        limit: u32,
    },
}

#[derive(Subcommand)]
pub enum MarksCmd {
    /// List spam and blocked contacts.
    List,
    /// Set a direct chat's contact to spam, blocked, or clear.
    Set {
        /// Chat GUID, name fragment, phone, or email.
        chat: String,
        /// `spam`, `blocked`, or `clear`.
        status: String,
    },
}

#[derive(Subcommand)]
pub enum SaveCmd {
    /// List saved messages.
    List,
    /// Save a message (newest in chat unless `--message-guid` is set).
    Add {
        /// Chat GUID or name fragment.
        chat: String,
        /// Message guid to save.
        #[arg(long)]
        message_guid: Option<String>,
    },
    /// Remove a save by message guid.
    Remove {
        message_guid: String,
    },
}

#[derive(Subcommand)]
pub enum TodoCmd {
    /// List todos.
    List,
    /// Add a todo tied to a chat.
    Add {
        chat: String,
        text: String,
        #[arg(long)]
        message_guid: Option<String>,
    },
    /// Toggle done on a todo id.
    Done {
        id: String,
    },
    /// Remove a todo.
    Remove {
        id: String,
    },
}

#[derive(Subcommand)]
pub enum RemindCmd {
    /// List reminders (including dismissed when `--all`).
    List {
        #[arg(long)]
        all: bool,
    },
    /// Schedule a reminder.
    Add {
        chat: String,
        text: String,
        /// Unix millis (overrides preset).
        #[arg(long)]
        at_ms: Option<i64>,
        /// `1h` or `tomorrow` (default `1h`).
        #[arg(long)]
        preset: Option<String>,
    },
    /// List due (not fired) reminders.
    Due,
    /// Dismiss by id.
    Dismiss {
        id: String,
    },
}

#[derive(Subcommand)]
pub enum NoiseCmd {
    /// List manually marked noise chat GUIDs.
    List,
    /// Mark a chat as noise (GUID or name fragment).
    Add {
        /// Chat GUID or name fragment.
        chat: String,
    },
    /// Remove a manual noise mark.
    Remove {
        /// Chat GUID or name fragment.
        chat: String,
    },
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

    /// Include contacts marked spam or blocked.
    #[arg(long)]
    pub spam: bool,
}

#[derive(Args)]
pub struct HistoryArgs {
    /// Chat GUID or name fragment.
    pub chat: String,

    #[arg(long, default_value_t = 50)]
    pub limit: u32,
}

#[derive(Args)]
pub struct SearchArgs {
    /// Search query (substring / fuzzy match on message text).
    pub query: String,

    /// Maximum hits to return (1–100).
    #[arg(long, default_value_t = 50)]
    pub limit: u32,

    /// Include hits from contacts marked spam or blocked.
    #[arg(long)]
    pub spam: bool,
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

    /// Queue as agent_pending — requires human Approve in tm / tm-gui.
    #[arg(long)]
    pub pending: bool,

    /// Send later: relative (`15m`, `1h`, `tonight`, `tomorrow`, `monday9`),
    /// RFC3339, or Unix epoch milliseconds.
    #[arg(long = "at")]
    pub send_at: Option<String>,
}
