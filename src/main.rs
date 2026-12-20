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
    /// Avec `add`/`remove`, modifie à la place le manifeste de cluster signé
    /// (issue #23 / F2) — sans démarrer le Hub.
    Members {
        #[command(subcommand)]
        action: Option<MembersAction>,
    },
    /// Opérations d'inspection de l'index global (issue #23 / F2).
    Index {
        #[command(subcommand)]
        action: IndexAction,
    },
    /// **Alias concis** de `index stats` (issue #23) : mêmes statistiques de
    /// l'index global, lecture seule de la base.
    Stats,
    /// Force le rescan immédiat d'un seul membre (synchrone, issue #23 / F2).
    Rescan {
        /// Id du membre à rescanner (ex. `nas`).
        member: String,
    },
    /// Rapatrie un album d'un membre vers sa propre bibliothèque (ADR 0008).
    /// Sans `--apply`, affiche seulement ce qui serait copié.
    Fetch {
        /// Id de l'album (`membre.idLocal`), ou texte à chercher.
        album: String,
        /// Membre dont `--dest` est la bibliothèque musicale.
        #[arg(long)]
        home: String,
        /// Racine musicale de ce membre, accessible depuis cette machine.
        #[arg(long)]
        dest: PathBuf,
        /// Copie réellement les fichiers.
        #[arg(long)]
        apply: bool,
    },
    /// Opérations sur le manifeste de cluster signé (JSON versionné, HMAC — issue #5).
    Manifest {
        #[command(subcommand)]
        action: ManifestAction,
    },
}

#[derive(Subcommand)]
enum MembersAction {
    /// Ajoute un membre au manifeste de cluster signé : le fichier
    /// (`manifest_path` de la config) est re-signé et réécrit en place.
    /// Aucun credential en clair : référence `env:` obligatoire. Le Hub doit
    /// être redémarré pour prendre le changement en compte.
    Add {
        /// Id du membre (segment valide : non vide, sans '.' ni espace).
        id: String,
        /// URL racine du serveur membre (validée anti-SSRF, issue #37).
        #[arg(long)]
        url: String,
        /// Compte de service exposé par le membre au Hub.
        #[arg(long)]
        service_user: String,
        /// Transport du flux audio (`direct` est refusé en v1, issue #58).
        #[arg(long, value_enum, default_value_t = TransportArg::Relay)]
        transport: TransportArg,
        /// Type de credential du compte de service.
        #[arg(long, value_enum, default_value_t = CredentialTypeArg::ApiKey)]
        credential_type: CredentialTypeArg,
        /// Nom de la variable d'environnement portant le credential.
        #[arg(long)]
        credential_env: String,
        /// Contact humain du membre (optionnel).
        #[arg(long)]
        contact: Option<String>,
        /// Variable d'environnement du token `POST /notify` (optionnel).
        #[arg(long)]
        notify_env: Option<String>,
    },
    /// Retire un membre du manifeste signé (re-signé, réécrit en place) et
    /// purge ses entrées de l'index (invariant §5 : pas d'orphelines).
    Remove {
        /// Id du membre à retirer.
        id: String,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum TransportArg {
    Relay,
    Direct,
}

#[derive(Clone, Copy, clap::ValueEnum)]
#[value(rename_all = "snake_case")]
enum CredentialTypeArg {
    ApiKey,
    Password,
}

#[derive(Subcommand)]
enum IndexAction {
    /// Statistiques de l'index global (issue #12 / C4, #23 / F2) :
    /// albums/artistes par membre, taux de couverture MBID, doublons
    /// inter-membres. **Lecture seule de la base** : aucun membre n'est
    /// contacté.
    Stats,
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
    // Journal : niveau via RUST_LOG, format JSON via SUBNET_LOG_FORMAT=json
    // (issue #22 / F1).
    subnet::logging::init();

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

    // `members add|remove` (issue #23 / F2) : modifie le manifeste signé sans
    // démarrer le Hub — aucun membre contacté, aucun credential résolu
    // (le manifeste ne contient que des références `env:`).
    if let Some(Commands::Members {
        action: Some(action),
    }) = &cli.command
    {
        let secret = config.manifest_secret_bytes()?;
        return match action {
            MembersAction::Add {
                id,
                url,
                service_user,
                transport,
                credential_type,
                credential_env,
                contact,
                notify_env,
            } => {
                members_add(
                    &config,
                    &secret,
                    id,
                    url,
                    service_user,
                    *transport,
                    *credential_type,
                    credential_env,
                    contact.as_deref(),
                    notify_env.as_deref(),
                )
                .await
            }
            MembersAction::Remove { id } => members_remove(&config, &secret, id).await,
        };
    }

    let state = AppState::build(config).await?;

    // Premier passage de découverte santé/capacités (profils persistés en
    // base, issue #6), puis scans périodiques en arrière-plan. `index stats`
    // est une lecture seule de la base : aucun membre n'est contacté.
    if !matches!(
        &cli.command,
        Some(Commands::Index { .. }) | Some(Commands::Stats)
    ) {
        state.registry.refresh_health(&state.store).await;
    }

    match &cli.command {
        Some(Commands::Scan) => return run_scan(&state).await,
        Some(Commands::Members { action: None }) => return run_members(&state).await,
        Some(Commands::Index {
            action: IndexAction::Stats,
        })
        | Some(Commands::Stats) => return run_stats(&state).await,
        Some(Commands::Rescan { member }) => return run_rescan(&state, member).await,
        Some(Commands::Fetch {
            album,
            home,
            dest,
            apply,
        }) => return run_fetch(&state, album, home, dest, *apply).await,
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

/// `subnet index stats` : statistiques de l'index global lues en base
/// (issue #12 / C4, #23 / F2) — aucun membre contacté, aucun appel réseau.
async fn run_stats(state: &AppState) -> Result<()> {
    let stats = state.store.index_stats().await?;
    print!("{}", subnet::index::stats::format_index_stats(&stats));
    Ok(())
}

/// Rapport d'un membre après scan : entrées par statut de match + état du
/// dernier scan (checkpoint de reprise, issue #9 / C1). Partagé par `scan`
/// (tous les membres) et `rescan` (un seul membre).
async fn print_member_scan_report(
    state: &AppState,
    member: &subnet::registry::member::Member,
) -> Result<()> {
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
        print_member_scan_report(state, &member).await?;
    }
    Ok(())
}

/// `subnet rescan <membre>` : rescan synchrone ciblé d'un seul membre
/// (issue #23 / F2). Membre inconnu → erreur explicite ; membre `down` →
/// rescan esquivé (affiché, pas d'erreur).
async fn run_rescan(state: &AppState, member: &str) -> Result<()> {
    use subnet::domain::MemberId;
    let id = MemberId(member.to_string());
    if !id.is_valid_segment() {
        return Err(subnet::error::Error::BadRequest(format!(
            "id de membre '{member}' invalide : segment non vide, sans '.' ni espace"
        )));
    }
    let start = std::time::Instant::now();
    match state.scan_member_now(&id).await? {
        Some(_) => {
            println!("rescan de {member} terminé en {:.1?}", start.elapsed());
            if let Some(m) = state.registry.get(&id).await {
                print_member_scan_report(state, &m).await?;
            }
        }
        None => println!("- {member}: membre down, rescan esquivé (non scanné)"),
    }
    Ok(())
}

/// `subnet fetch` (ADR 0008). Un argument qui n'est pas un album de l'index
/// est cherché comme texte.
async fn run_fetch(
    state: &AppState,
    album: &str,
    home: &str,
    dest: &Path,
    apply: bool,
) -> Result<()> {
    use subnet::domain::{ComposedId, MemberId};
    use subnet::fetch::{self, Action};
    use subnet::index::model::EntryKind;

    let home = MemberId(home.to_string());
    let id = match album.parse::<ComposedId>() {
        Ok(id) => state
            .query
            .resolve(&id)
            .await?
            .iter()
            .any(|e| e.kind == EntryKind::Album)
            .then_some(id),
        Err(_) => None,
    };
    let Some(id) = id else {
        let found = state.store.search(album, 1_000).await?;
        let albums = found
            .iter()
            .filter(|e| e.kind == EntryKind::Album && e.member != home);
        let mut count = 0;
        for e in albums {
            println!("{}  {} — {}", e.composed_id(), e.artist, e.title);
            count += 1;
        }
        println!("{count} album(s) hors de '{home}' ; relancer avec l'id voulu");
        return Ok(());
    };

    let plan = fetch::plan(state, &id, &home, dest).await?;
    let (mut count, mut bytes) = (0, 0);
    for item in &plan.items {
        match &item.action {
            Action::Copy => {
                count += 1;
                bytes += item.size.unwrap_or(0);
                println!("à copier      {}", item.path.display());
            }
            Action::Owned(copy) => println!("déjà chez toi {} ({copy})", item.title),
            Action::Present => println!("déjà copié    {}", item.path.display()),
        }
    }
    println!(
        "{count} fichier(s) à copier ({:.1} Mo) vers {}",
        bytes as f64 / 1e6,
        dest.display()
    );
    if apply {
        let copied = fetch::apply(state, &plan).await?;
        println!("{copied} fichier(s) copié(s) ; lancer un scan du membre '{home}'");
    } else {
        println!("aperçu seulement : ajouter --apply pour copier");
    }
    Ok(())
}

/// `subnet members add` (issue #23 / F2) : ajoute un membre au manifeste signé
/// chargé depuis `manifest_path`, re-signe et réécrit le fichier en place.
/// Le Hub n'est pas démarré : aucun membre contacté, aucun credential résolu
/// (références `env:` uniquement, jamais de secret en clair).
#[allow(clippy::too_many_arguments)]
async fn members_add(
    config: &Config,
    secret: &[u8],
    id: &str,
    url: &str,
    service_user: &str,
    transport: TransportArg,
    credential_type: CredentialTypeArg,
    credential_env: &str,
    contact: Option<&str>,
    notify_env: Option<&str>,
) -> Result<()> {
    use subnet::registry::manifest::{CredentialRef, ManifestMember, NotifyRef, SignedManifest};
    use subnet::registry::member::Transport;
    let path = PathBuf::from(&config.manifest_path);
    let mut signed = SignedManifest::load(&path, secret)?;
    if signed.manifest.members.iter().any(|m| m.id == id) {
        return Err(subnet::error::Error::Config(format!(
            "membre '{id}' déjà présent dans le manifeste {}",
            path.display()
        )));
    }
    let transport = match transport {
        TransportArg::Relay => Transport::Relay,
        TransportArg::Direct => Transport::Direct,
    };
    let credential = match credential_type {
        CredentialTypeArg::ApiKey => CredentialRef::ApiKey {
            env: credential_env.to_string(),
        },
        CredentialTypeArg::Password => CredentialRef::Password {
            env: credential_env.to_string(),
        },
    };
    signed.manifest.members.push(ManifestMember {
        id: id.to_string(),
        url: url.to_string(),
        transport,
        service_user: service_user.to_string(),
        contact: contact.map(str::to_string),
        credential,
        notify: notify_env.map(|env| NotifyRef {
            env: env.to_string(),
        }),
    });
    // Validation stricte du corps modifié (rejette notamment `direct` en v1,
    // SEC-N5, et un id/une url invalide) avant re-signature.
    signed.manifest.validate()?;
    write_signed_manifest(&path, &signed.manifest, secret)?;
    println!(
        "membre '{id}' ajouté au manifeste {} ({} membre(s)) — redémarrer le Hub pour prise en compte",
        path.display(),
        signed.manifest.members.len()
    );
    Ok(())
}

/// `subnet members remove` (issue #23 / F2) : retire un membre du manifeste
/// signé, re-signe et réécrit le fichier, puis purge ses entrées de l'index
/// (invariant §5 : pas d'entrées orphelines après départ d'un membre).
async fn members_remove(config: &Config, secret: &[u8], id: &str) -> Result<()> {
    use subnet::domain::MemberId;
    use subnet::index::store::IndexStore;
    use subnet::registry::manifest::SignedManifest;
    let path = PathBuf::from(&config.manifest_path);
    let mut signed = SignedManifest::load(&path, secret)?;
    let Some(pos) = signed.manifest.members.iter().position(|m| m.id == id) else {
        return Err(subnet::error::Error::Config(format!(
            "membre '{id}' inconnu du manifeste {}",
            path.display()
        )));
    };
    signed.manifest.members.remove(pos);
    // Refuse un manifeste vide (validation stricte).
    signed.manifest.validate()?;
    let remaining = signed.manifest.members.len();
    write_signed_manifest(&path, &signed.manifest, secret)?;
    // Purge des entrées d'index du membre retiré (invariant §5).
    let store = IndexStore::connect(&config.database_url).await?;
    store.migrate().await?;
    let purged = store.delete_member(&MemberId(id.to_string())).await?;
    println!(
        "membre '{id}' retiré du manifeste {} ({remaining} membre(s)), {purged} entrée(s) d'index purgée(s) — redémarrer le Hub pour prise en compte",
        path.display()
    );
    Ok(())
}

/// Re-signe un corps de manifeste et réécrit l'enveloppe signée en place.
fn write_signed_manifest(
    path: &Path,
    body: &subnet::registry::manifest::ManifestBody,
    secret: &[u8],
) -> Result<()> {
    use subnet::registry::manifest::SignedManifest;
    let signed = SignedManifest::sign(body, secret)?;
    let json = serde_json::to_string_pretty(&signed)
        .map_err(|e| subnet::error::Error::Config(format!("sérialisation: {e}")))?;
    std::fs::write(path, format!("{json}\n")).map_err(|e| {
        subnet::error::Error::Config(format!("écriture de {}: {e}", path.display()))
    })?;
    Ok(())
}
