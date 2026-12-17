use clap::Parser;
use psa_server::config::{Cli, Command};

#[derive(Debug, thiserror::Error)]
enum StartupError {
    #[error(transparent)]
    Config(#[from] psa_server::config::ConfigError),
    #[error(transparent)]
    Server(#[from] psa_server::server::ServerError),
}

fn main() -> Result<(), StartupError> {
    // The embedded local probe links this executable as agent commands.
    if let Some(code) = psa_probe::cli::shim::run_if_invoked() {
        std::process::exit(code);
    }
    start()
}

#[tokio::main]
async fn start() -> Result<(), StartupError> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,psa_server=info,psa_agents=info".into()),
        )
        .init();
    match Cli::parse().command {
        Command::Start(options) => psa_server::server::start(options.resolve().await?).await?,
    }
    Ok(())
}
