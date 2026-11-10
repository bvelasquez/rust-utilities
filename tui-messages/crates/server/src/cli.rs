use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "tmd", about = "Mac-side iMessage sync server")]
pub struct Cli {
    #[arg(
        long,
        global = true,
        help = "Emit JSON lines on stdout for machine-readable output"
    )]
    pub json: bool,

    #[command(subcommand)]
    pub cmd: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Run the HTTP sync API.
    Serve(ServeArgs),
    /// Initial host setup (Tailscale, LAN, agent).
    Setup(SetupArgs),
    /// Health and permission checks.
    Doctor,
    /// Pair a new client device.
    Pair(PairArgs),
    /// List or revoke paired devices.
    Devices(DevicesArgs),
    /// Show daemon / setup status.
    Status,
    /// Show recent server logs.
    Logs(LogsArgs),
    /// Remove the sync agent and optional data.
    Uninstall(UninstallArgs),
}

#[derive(Args)]
pub struct ServeArgs {
    #[arg(long = "bind", action = clap::ArgAction::Append, help = "Bind address (repeatable)")]
    pub bind: Vec<String>,

    #[arg(long, default_value_t = 7878)]
    pub port: u16,

    #[arg(long, env = "TMD_DATA_DIR")]
    pub data_dir: Option<PathBuf>,
}

#[derive(Args)]
pub struct SetupArgs {
    #[arg(long)]
    pub tailscale_serve: bool,

    #[arg(long)]
    pub lan: bool,

    #[arg(long)]
    pub yes: bool,

    #[arg(long)]
    pub no_agent: bool,
}

#[derive(Args)]
pub struct PairArgs {
    #[arg(long, help = "Human-readable label for the pairing session")]
    pub name: Option<String>,
}

#[derive(Args)]
pub struct DevicesArgs {
    #[command(subcommand)]
    pub cmd: Option<DevicesCommand>,
}

#[derive(Subcommand)]
pub enum DevicesCommand {
    /// List paired devices (default when no subcommand).
    List,
    /// Revoke a paired device by ID.
    Revoke { id: String },
}

#[derive(Args)]
pub struct LogsArgs {
    #[arg(short = 'f', long)]
    pub follow: bool,

    #[arg(short = 'n', long, default_value_t = 100)]
    pub lines: usize,
}

#[derive(Args)]
pub struct UninstallArgs {
    #[arg(long, help = "Delete local databases and pairing state")]
    pub purge: bool,
}
