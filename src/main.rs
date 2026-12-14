use std::path::{Path, PathBuf};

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
    /// Affiche les profils de capacités persistés des membres du cluster
    /// (découverte `ping` + `getOpenSubsonicExtensions`, issue #6) :
    /// santé, mode (OpenSubsonic / noyau 1.13+), version serveur, extensions.
    Members,
    /// Statistiques de l'index global (issue #12 / C4) : albums/artistes par
    /// membre, taux de couverture MBID, doublons inter-membres. **Lecture
    /// seule de la base** : aucun membre n'est contacté.
    Stats,
    /// Opérations sur le manifeste de cluster signé (JSON versionné, HMAC — issue #5).
    Manifest {
        #[command(subcommand)]
        action: ManifestAction,
    },
}

#[derive(Subcommand)]
enum ManifestAction {
    /// Signe un manifeste non signé (corps JSON) → écrit l'enveloppe signée
    /// `{ "manifest": ..., "signature": "hex:..." }`. Le secret HMAC est lu
    /// depuis la config (`manifest_hmac_secret`).
    Sign {
        /// Fichier JSON du corps du manifeste (ex. manifest.example.json).
        #[arg(long)]
        input: PathBuf,
        /// Fichier de sortie signé (ex. manifest.json, gitignoré).
        #[arg(long)]
        output: PathBuf,
    },
    /// Vérifie un manifeste signé (signature HMAC + schéma) sans démarrer le Hub.
    Verify {
        /// Manifeste signé à vérifier (défaut : `manifest_path` de la config).
        #[arg(long)]
        path: Option<PathBuf>,
    },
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

    if let Some(Commands::Manifest { action }) = &cli.command {
        let secret = config.manifest_secret_bytes()?;
        return match action {
            ManifestAction::Sign { input, output } => manifest_sign(&secret, input, output),
            ManifestAction::Verify { path } => {
                let path = path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from(&config.manifest_path));
                manifest_verify(&secret, &path)
            }
        };
    }

    let state = AppState::build(config).await?;

    // Premier passage de découverte santé/capacités (profils persistés en
    // base, issue #6), puis scans périodiques en arrière-plan. `stats` est
    // une lecture seule de la base : aucun membre n'est contacté (issue #12).
    if !matches!(&cli.command, Some(Commands::Stats)) {
        state.registry.refresh_health(&state.store).await;
    }

    match &cli.command {
        Some(Commands::Scan) => return run_scan(&state).await,
        Some(Commands::Members) => return run_members(&state).await,
        Some(Commands::Stats) => return run_stats(&state).await,
        _ => {}
    }

    // Sondage de santé continu (issue #7) + scans périodiques de l'index.
    state.spawn_health_checks();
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

/// `subnet manifest sign` : signe le corps JSON `input` (schéma strict validé)
/// et écrit l'enveloppe signée dans `output`. Aucun credential n'est requis :
/// le manifeste ne contient que des références `env:`.
fn manifest_sign(secret: &[u8], input: &Path, output: &Path) -> Result<()> {
    use subnet::registry::manifest::{ManifestBody, SignedManifest};
    let raw = std::fs::read_to_string(input).map_err(|e| {
        subnet::error::Error::Config(format!("lecture de {}: {e}", input.display()))
    })?;
    let body: ManifestBody = serde_json::from_str(&raw).map_err(|e| {
        subnet::error::Error::Config(format!(
            "corps de manifeste {} non conforme au schéma: {e}",
            input.display()
        ))
    })?;
    body.validate()?;
    let signed = SignedManifest::sign(&body, secret)?;
    let json = serde_json::to_string_pretty(&signed)
        .map_err(|e| subnet::error::Error::Config(format!("sérialisation: {e}")))?;
    std::fs::write(output, format!("{json}\n")).map_err(|e| {
        subnet::error::Error::Config(format!("écriture de {}: {e}", output.display()))
    })?;
    println!(
        "manifeste signé : cluster '{}', {} membre(s) → {}",
        body.cluster,
        body.members.len(),
        output.display()
    );
    Ok(())
}

/// `subnet manifest verify` : vérifie la signature HMAC et le schéma d'un
/// manifeste signé (refus intégral si invalide), affiche son résumé.
fn manifest_verify(secret: &[u8], path: &Path) -> Result<()> {
    use subnet::registry::manifest::SignedManifest;
    let signed = SignedManifest::load(path, secret)?;
    println!(
        "manifeste {} valide : version {}, cluster '{}', {} membre(s) : {}",
        path.display(),
        signed.manifest.version,
        signed.manifest.cluster,
        signed.manifest.members.len(),
        signed
            .manifest
            .members
            .iter()
            .map(|m| m.id.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(())
}

/// `subnet members` : affiche les profils de capacités persistés des membres
/// (issue #6, critère « profil persisté et affichable »). La découverte a lieu
/// au démarrage du Hub (et à chaque scan périodique) ; cette commande lit
/// la base sans interroger les membres.
async fn run_members(state: &AppState) -> Result<()> {
    let profiles = state.store.member_profiles().await?;
    print!(
        "{}",
        subnet::registry::profile::format_member_profiles(&profiles)
    );
    Ok(())
}

/// `subnet stats` : statistiques de l'index global lues en base (issue #12 /
/// C4) — aucun membre contacté, aucun appel réseau.
async fn run_stats(state: &AppState) -> Result<()> {
    let stats = state.store.index_stats().await?;
    print!("{}", subnet::index::stats::format_index_stats(&stats));
    Ok(())
}

/// `subnet scan` : scan synchrone + rapport (durée, entrées par membre,
/// statut du dernier scan et checkpoint — issue #9 / C1).
async fn run_scan(state: &AppState) -> Result<()> {
    let start = std::time::Instant::now();
    state.scan_now().await?;
    let elapsed = start.elapsed();
    println!("scan terminé en {elapsed:.1?}");
    for member in state.registry.members().await {
        if !member.is_available() {
            println!("- {}: {} (esquivé, non scanné)", member.id, member.status);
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
        // État du dernier scan (issue #9 / C1) : statut + checkpoint de
        // reprise (offset de pagination) + entrées écrites par ce scan.
        if let Some(scan) = state.store.get_scan(&member.id).await? {
            println!(
                "    dernier scan : statut={:?}, entrées={}, checkpoint offset={}, scan_id={}",
                scan.status, scan.entries, scan.offset, scan.scan_id
            );
        }
    }
    Ok(())
}
