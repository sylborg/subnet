use std::path::PathBuf;

use clap::Parser;

use subnet::app::AppState;
use subnet::config::Config;
use subnet::error::Result;
use subnet::facade;

#[derive(Parser)]
#[command(
    name = "subnet",
    version,
    about = "Surcouche de fédération Subsonic/OpenSubsonic (Hub agrégateur)"
)]
struct Cli {
    /// Chemin de la configuration TOML.
    #[arg(long, env = "SUBNET_CONFIG", default_value = "config.toml")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cli = Cli::parse();
    let config = Config::load(&cli.config)?;
    let state = AppState::build(config).await?;

    // Premier passage de santé/capacités, puis scans périodiques en arrière-plan.
    state.registry.refresh_health().await;
    state.spawn_periodic_scan();

    let app = facade::router(state.clone());
    let listener = tokio::net::TcpListener::bind(&state.config.listen_addr).await?;
    tracing::info!(
        addr = %state.config.listen_addr,
        version = env!("CARGO_PKG_VERSION"),
        "Subnet démarré"
    );
    axum::serve(listener, app.into_make_service()).await?;
    Ok(())
}
