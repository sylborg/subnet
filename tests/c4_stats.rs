//! Tests d'intégration de l'issue #12 ([C4] Statistiques d'index) :
//! une vue CLI `subnet index stats` qui affiche, **sans dépendance lourde** et d'un
//! coup d'œil :
//! - albums/artistes **par membre** ;
//! - le **taux de couverture MBID** (global et par membre) ;
//! - les **doublons inter-membres** (groupes de réconciliation `entry_key`
//!   présents sur > 1 membre, issue #10).
//!
//! - `stats_index_apres_scan_2_membres` : compteurs exacts au niveau store
//!   après scan de 2 stubs identiques (mêmes 5 morceaux, `so-1` avec MBID) ;
//! - `cli_scan_puis_stats` : bout en bout via le binaire (`subnet scan` puis
//!   `subnet index stats`), la commande stats lit la base **sans contacter** les
//!   membres (aucun stub requis au moment du stats).

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use subnet::app::AppState;
use subnet::index::format_index_stats;
use subnet::subsonic_stub;

use common::{build_state, config_with_members, pure_credential, spawn_stub};

const ENV_A: &str = "SUBNET_C4_TEST_A_PASSWORD";
const ENV_B: &str = "SUBNET_C4_TEST_B_PASSWORD";

/// Hub à 2 membres : deux stubs Subsonic purs avec le même catalogue en dur
/// (5 morceaux, `so-1` avec `mbid-song-1` des deux côtés).
async fn hub_2_instances() -> (
    AppState,
    Arc<subsonic_stub::StubState>,
    Arc<subsonic_stub::StubState>,
) {
    let (url_a, stub_a) = spawn_stub(false).await;
    let (url_b, stub_b) = spawn_stub(false).await;
    let members = vec![
        common::manifest_member("m1", &url_a, pure_credential(ENV_A)),
        common::manifest_member("m2", &url_b, pure_credential(ENV_B)),
    ];
    let cfg = config_with_members(members, "c4", 3600);
    let state = build_state(cfg).await;
    state.registry.refresh_health(&state.store).await;
    (state, stub_a, stub_b)
}

/// Critères C4 au niveau store : albums/artistes par membre, couverture MBID,
/// doublons inter-membres — après scan de 2 membres au catalogue identique.
#[tokio::test]
async fn stats_index_apres_scan_2_membres() {
    let (state, _a, _b) = hub_2_instances().await;
    state.scan_now().await.expect("scan initial");

    let stats = state.store.index_stats().await.unwrap();

    // Global : 18 entrées (9+9 = morceaux+albums+artistes, issue #14 / D2),
    // 2 albums, 2 artistes distincts, 6 entrées avec MBID (so-1, al-1, ar-1
    // des deux côtés).
    assert_eq!(stats.total_entries, 18);
    assert_eq!(stats.total_albums, 2);
    assert_eq!(stats.total_artists, 2);
    assert_eq!(stats.with_mbid, 6);
    assert!(
        (stats.mbid_coverage_pct - 33.3).abs() < 0.05,
        "couverture MBID 33.3%"
    );

    // Groupes de réconciliation : 9 contenus distincts (5 morceaux + 2 albums
    // + 2 artistes) — les deux stubs ayant le même catalogue, les 9 sont
    // présents sur les deux membres = 9 doublons inter-membres.
    assert_eq!(stats.groups, 9);
    assert_eq!(
        stats.duplicate_groups, 9,
        "les 9 contenus sont sur m1 et m2"
    );
    assert_eq!(stats.weak_matches, 0);

    // Détail des doublons, triés, avec label lisible (jamais la clé interne).
    let labels: Vec<&str> = stats.duplicates.iter().map(|d| d.label.as_str()).collect();
    assert!(labels.contains(&"mbid-song-1"), "{labels:?}");
    assert!(labels.contains(&"mbid-album-1"), "{labels:?}");
    assert!(labels.contains(&"mbid-artiste-a"), "{labels:?}");
    assert!(
        labels.contains(&"Song Sans Mbid | Artiste A | 2020"),
        "{labels:?}"
    );
    assert_eq!(stats.duplicates.len(), 9);
    assert!(stats
        .duplicates
        .iter()
        .all(|d| d.members == 2 && d.occurrences == 2));

    // Par membre : 9 entrées, 2 albums, 2 artistes, 3 MBID (33.3%).
    assert_eq!(stats.members.len(), 2);
    for m in &stats.members {
        assert_eq!(m.entries, 9);
        assert_eq!(m.albums, 2);
        assert_eq!(m.artists, 2);
        assert_eq!(m.with_mbid, 3);
        assert!((m.mbid_coverage_pct - 33.3).abs() < 0.05);
        assert_eq!(m.exact_mbid, 3);
        assert_eq!(m.heuristic, 6);
        assert_eq!(m.weak_match, 0);
    }

    // Le rendu texte contient tout ce qui doit être visible d'un coup d'œil.
    let s = format_index_stats(&stats);
    assert!(
        s.contains("couverture MBID : 33.3% (6 entrées avec musicBrainzId)"),
        "{s}"
    );
    assert!(s.contains("dont 9 doublon(s) inter-membres"), "{s}");
    assert!(s.contains("m1") && s.contains("m2"), "{s}");
    assert!(!s.contains("heur:"), "clé interne jamais affichée: {s}");
}

// --- CLI de bout en bout ---

fn temp_path(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "subnet-c4cli-{name}-{}-{}-{nanos}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ))
}

/// Lance `subnet --config <cfg> <args...>` (bloquant, timeout 30 s) et
/// retourne (code, stdout, stderr).
async fn run_cli(config: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let cfg = config.to_path_buf();
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        tokio::task::spawn_blocking(move || {
            let out = Command::new(env!("CARGO_BIN_EXE_subnet"))
                .arg("--config")
                .arg(cfg)
                .args(&args)
                .output()
                .expect("lancement du binaire subnet");
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        }),
    )
    .await
    .expect("timeout 30 s dépassé pour le binaire subnet")
    .expect("tâche spawn_blocking du binaire subnet")
}

/// Critère C4 « vue CLI » : `subnet scan` puis `subnet index stats` — la commande
/// stats affiche la couverture MBID et les doublons, en lisant uniquement la
/// base (les stubs sont arrêtés entre les deux : aucun appel réseau possible).
#[tokio::test]
async fn cli_scan_puis_stats_sans_reseau() {
    let (url_a, stub_a) = spawn_stub(false).await;
    let (url_b, stub_b) = spawn_stub(false).await;
    let members = vec![
        common::manifest_member("m1", &url_a, pure_credential(ENV_A)),
        common::manifest_member("m2", &url_b, pure_credential(ENV_B)),
    ];
    let manifest_path = common::write_signed_manifest(members);
    let db_url = common::temp_db_url("c4cli");

    let cfg = temp_path("config.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
listen_addr = "127.0.0.1:0"
database_url = "{db_url}"
manifest_path = "{manifest_path}"
manifest_hmac_secret = "hex:{MANIFEST_SECRET}"
stream_token_secret = "hex:{MANIFEST_SECRET}"
stream_token_ttl_secs = 300
scan_interval_secs = 3600

[[users]]
name = "alice"
password = "alice-pass"
"#,
            MANIFEST_SECRET = common::MANIFEST_SECRET_HEX
        ),
    )
    .unwrap();

    // 1. scan via le binaire (contacte les stubs locaux).
    let (code, stdout, stderr) = run_cli(&cfg, &["scan"]).await;
    assert_eq!(code, Some(0), "scan CLI: {stderr}");
    assert!(stdout.contains("scan terminé"), "{stdout}");
    assert!(stdout.contains("m1") && stdout.contains("m2"), "{stdout}");

    // 2. stats via le binaire, stubs arrêtés : lecture seule de la base.
    drop(stub_a);
    drop(stub_b);
    let (code, stdout, stderr) = run_cli(&cfg, &["index", "stats"]).await;
    assert_eq!(code, Some(0), "stats CLI: {stderr}");
    assert!(
        stdout.contains("index global : 18 entrées, 2 albums, 2 artistes"),
        "{stdout}"
    );
    assert!(
        stdout.contains("couverture MBID : 33.3% (6 entrées avec musicBrainzId)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("dont 9 doublon(s) inter-membres"),
        "{stdout}"
    );
    assert!(
        stdout.contains("mbid-song-1 : 2 membre(s), 2 occurrence(s)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Song Sans Mbid | Artiste A | 2020"),
        "{stdout}"
    );
    // Tableau par membre présent.
    assert!(
        stdout.contains("membre") && stdout.contains("m1") && stdout.contains("m2"),
        "{stdout}"
    );
    // Jamais de clé interne ni de secret.
    assert!(!stdout.contains("heur:"), "{stdout}");
    assert!(!stdout.contains("mbid:mbid"), "{stdout}");
}
