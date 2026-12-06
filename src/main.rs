use std::path::PathBuf;

use clap::{Parser, Subcommand};

use subnet::app::AppState;
use subnet::config::Config;
use subnet::error::Result;
use subnet::facade;
use subnet::index::MatchStatus;

#[derive(Parser)]
#[command(
    name = "subnet",
    version,
    about = "Surcouche de fédération Subsonic/OpenSubsonic (Hub agrégateur)"
)]
struct Cli {
    /// Chemin de la configuration TOML.
    #[arg(
        long,
        env = "SUBNET_CONFIG",
        default_value = "config.toml",
        global = true
    )]
    config: PathBuf,
    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Scanne tous les membres sains maintenant (synchrone), affiche la durée
    /// et le nombre d'entrées indexées par membre. Test d'acceptation #29 :
    /// scan complet du NAS < 15 min pour ~10k titres.
    Scan,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cli = Cli::parse();
    let config = Config::load(&cli.config)?;
    let state = AppState::build(config).await?;

    // Premier passage de santé/capacités, puis scans périodiques en arrière-plan.
    state.registry.refresh_health().await;

    if let Some(Commands::Scan) = cli.command {
        return run_scan(&state).await;
    }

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

/// `subnet scan` : scan synchrone + rapport (durée, entrées par membre et statut).
async fn run_scan(state: &AppState) -> Result<()> {
    let start = std::time::Instant::now();
    state.scan_now().await?;
    let elapsed = start.elapsed();
    println!("scan terminé en {elapsed:.1?}");
    for member in state.registry.members().await {
        if !member.healthy {
            println!("- {}: dégradé (ping KO), non scanné", member.id);
            continue;
        }
        let exact = state
            .store
            .count_by_status(&member.id, MatchStatus::ExactMbid)
            .await?;
        let heur = state
            .store
            .count_by_status(&member.id, MatchStatus::Heuristic)
            .await?;
        let weak = state
            .store
            .count_by_status(&member.id, MatchStatus::WeakMatch)
            .await?;
        println!(
            "- {}: {} entrées (mbid={exact}, heuristique/mode dégradé={heur}, match faible={weak})",
            member.id,
            exact + heur + weak
        );
    }
    Ok(())
}
