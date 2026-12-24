mod adapter_session;
mod app_wiring;
mod cli_args;
mod commands;
mod daemon_process;

use app_wiring::AppWiring;
use clap::Parser;
use cli_args::Cli;
use drive_api::app_config::{AppConfig, AppPaths};
use drive_api::app_error::Result;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    if let Err(err) = run().await {
        eprintln!("Error: {err}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    let cli = Cli::parse();
    let paths = AppPaths::resolve()?;
    paths.ensure_dirs()?;
    let config = AppConfig::load(&paths)?;
    config.save_default_if_missing(&paths)?;

    let wiring =
        AppWiring::new_with_secret_file(paths, config, cli.credentials_secret_file.clone())?;
    commands::dispatch(cli, &wiring).await
}
