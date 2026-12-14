use clap::Parser;
use tm_tui::args::{Cli, Command};

#[tokio::main]
async fn main() {
    let cli = Cli::parse();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let result = async {
        match cli.cmd {
            None => tm_tui::app::run(cli.json).await,
            Some(Command::Connect(ref args)) => {
                tm_tui::onboarding::run_connect(args, cli.json).await
            }
            Some(Command::Doctor) => tm_tui::onboarding::run_doctor(cli.json).await,
            Some(Command::Chats(ref args)) => tm_tui::cli::chats::run(args, cli.json).await,
            Some(Command::History(ref args)) => tm_tui::cli::history::run(args, cli.json).await,
            Some(Command::Search(ref args)) => tm_tui::cli::search::run(args, cli.json).await,
            Some(Command::Send(ref args)) => tm_tui::cli::send::run(args, cli.json).await,
            Some(Command::Capabilities) => tm_tui::cli::capabilities::run(cli.json).await,
            Some(Command::Help) => tm_tui::cli::help::run(cli.json).await,
            Some(Command::Config) => tm_tui::cli::config_cmd::run(cli.json).await,
            Some(Command::Facts(ref args)) => tm_tui::cli::facts::run(args, cli.json).await,
            Some(Command::Noise { ref cmd }) => tm_tui::cli::noise::run(cmd, cli.json).await,
            Some(Command::Save { ref cmd }) => tm_tui::cli::save::run(cmd, cli.json).await,
            Some(Command::Todo { ref cmd }) => tm_tui::cli::todo_cmd::run(cmd, cli.json).await,
            Some(Command::Remind { ref cmd }) => tm_tui::cli::remind::run(cmd, cli.json).await,
            Some(Command::Marks { ref cmd }) => tm_tui::cli::marks::run(cmd, cli.json).await,
            Some(Command::Tone { ref cmd }) => tm_tui::cli::tone::run(cmd.as_ref(), cli.json).await,
            Some(Command::Audit(ref args)) => tm_tui::cli::audit::run(args, cli.json).await,
        }
    }
    .await;

    if let Err(err) = result {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}
