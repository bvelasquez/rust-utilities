use clap::Parser;

#[derive(Parser)]
#[command(name = "tm-gui", about = "Desktop Messages client")]
struct Cli {
    /// Accepted for parity with `tm --json`. The windowed client ignores it.
    #[arg(long)]
    json: bool,
}

fn main() {
    let cli = Cli::parse();
    let _ = cli.json;

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    if let Err(err) = tm_gui::run() {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}
