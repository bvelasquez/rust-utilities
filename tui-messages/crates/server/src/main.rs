use clap::Parser;
use tm_server::cli::{Cli, Command};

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
            Command::Serve(ref args) => tm_server::api::serve::run(args, cli.json).await,
            Command::Setup(ref args) => tm_server::setup::run_setup(args, cli.json).await,
            Command::Doctor => tm_server::checks::run_doctor(cli.json).await,
            Command::Pair(ref args) => tm_server::pair::run_pair(args, cli.json).await,
            Command::Devices(ref args) => tm_server::pair::run_devices(args, cli.json).await,
            Command::Status => tm_server::setup::run_status(cli.json).await,
            Command::Logs(ref args) => tm_server::setup::run_logs(args).await,
            Command::Uninstall(ref args) => {
                tm_server::agent_install::run_uninstall(args, cli.json).await
            }
        }
    }
    .await;

    if let Err(err) = result {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}
