//! Tests d'intégration de l'issue #9 ([C1] Scanner incrémental d'un membre) :
//! synchroniser la bibliothèque de membres (getAlbumList2 paginé + getAlbum)
//! dans l'index, avec **scan complet initial + incrémental (reprise sur
//! checkpoint)**.
//!
//! Couvre les critères de l'issue :
//! - scan complet initial sur **3 instances** (stub Subsonic pur, stub
//!   OpenSubsonic, stub à gros catalogue), dont une **> 10 000 morceaux**
//!   (1 200 albums x 10 = 12 000) — les « instances réelles » restent à valider
//!   manuellement (le binaire `subsonic_stub` sert à ça, cf. issue #29) ;
//! - rescan incrémental sans changement : aucune perte, pas de delete upfront ;
//! - ajout/suppression côté membre : purge par génération en fin de scan ;
//! - scan en échec : aucune purge (cache cohérent), statut `failed` ;
//! - scan interrompu : reprise sur checkpoint (même `scan_id`, offset repris) ;
//! - un seul scan à la fois par membre (verrou).
//!
//! Les scénarios d'interruption/reprise/concurrence sont en tests unitaires
//! de `src/index/scan.rs` (abort de tâche) ; ici on reste au niveau Hub.

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use subnet::app::AppState;
use subnet::domain::MemberId;
use subnet::index::ScanStatus;
use subnet::subsonic_stub;

use common::{build_state, config_with_members, open_credential, pure_credential, spawn_stub};

const ENV_PUR: &str = "SUBNET_C1_TEST_PUR_PASSWORD";
const ENV_OS: &str = "SUBNET_C1_TEST_OS_API_KEY";
const ENV_GROS: &str = "SUBNET_C1_TEST_GROS_PASSWORD";

/// Hub à 3 membres : `pur` (Subsonic pur, catalogue en dur 5 morceaux),
/// `os` (OpenSubsonic, apiKey, catalogue en dur 5 morceaux), `gros`
/// (Subsonic pur, 1 200 albums générés = 12 000 morceaux > 10k).
async fn hub_3_instances() -> (
    AppState,
    Arc<subsonic_stub::StubState>,
    Arc<subsonic_stub::StubState>,
    Arc<subsonic_stub::StubState>,
) {
    let (url_pur, stub_pur) = spawn_stub(false).await;
    let (url_os, stub_os) = spawn_stub(true).await;
    let (url_gros, stub_gros) = subsonic_stub::spawn_with_catalog(
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        common::STUB_PASSWORD,
        false,
        1200,
    )
    .await;

    let members = vec![
        common::manifest_member("pur", &url_pur, pure_credential(ENV_PUR)),
        common::manifest_member("os", &url_os, open_credential(ENV_OS)),
        common::manifest_member("gros", &url_gros, pure_credential(ENV_GROS)),
    ];
    let cfg = config_with_members(members, "c1", 3600);
    let state = build_state(cfg).await;
    state.registry.refresh_health(&state.store).await;
    (state, stub_pur, stub_os, stub_gros)
}

/// Critère issue #9 : scan complet initial sur 3 instances, dont une > 10k
/// morceaux — l'index global est rempli, paginé (3 pages de 500 pour le gros),
/// chaque membre a un scan marqué `complete`.
#[tokio::test]
async fn scan_initial_complet_3_instances_dont_une_10k() {
    let (state, _stub_pur, _stub_os, stub_gros) = hub_3_instances().await;

    state.scan_now().await.expect("scan initial");

    // Index rempli : 9 + 9 + 13 202 = 13 220 entrées (morceaux + albums +
    // artistes, issue #14 / D2).
    assert_eq!(state.store.count().await.unwrap(), 13_220);
    assert_eq!(
        state
            .store
            .count_member(&MemberId("pur".into()))
            .await
            .unwrap(),
        9
    );
    assert_eq!(
        state
            .store
            .count_member(&MemberId("os".into()))
            .await
            .unwrap(),
        9
    );
    assert_eq!(
        state
            .store
            .count_member(&MemberId("gros".into()))
            .await
            .unwrap(),
        13_202,
        "> 10k morceaux indexés"
    );
    assert_eq!(
        state
            .store
            .count_kind(&MemberId("gros".into()), subnet::index::EntryKind::Track)
            .await
            .unwrap(),
        12_000,
        "> 10k morceaux (kind=track) indexés"
    );

    // Pagination du gros membre : 3 pages (0, 500, 1000).
    assert_eq!(stub_gros.album_list2_offsets(), vec![0, 500, 1000]);

    // Un scan `complete` par membre.
    let scans = state.store.all_scans().await.unwrap();
    assert_eq!(scans.len(), 3);
    for s in &scans {
        assert_eq!(s.status, ScanStatus::Complete, "membre {}", s.member);
        assert!(s.finished_at.is_some());
    }
    let gros = scans.iter().find(|s| s.member.0 == "gros").unwrap();
    assert_eq!(gros.entries, 13_202);
    // Toutes les entrées du gros membre portent son scan_id.
    assert_eq!(
        state
            .store
            .count_by_scan(&MemberId("gros".into()), &gros.scan_id)
            .await
            .unwrap(),
        13_202
    );
}

/// Scan incrémental : un rescan sans changement côté membre ne perd rien
/// (pas de delete upfront), démarre une nouvelle génération (scan_id neuf).
#[tokio::test]
async fn rescan_sans_changement_est_incremental() {
    let (state, _a, _b, _c) = hub_3_instances().await;
    state.scan_now().await.unwrap();
    let scan_avant = state
        .store
        .get_scan(&MemberId("pur".into()))
        .await
        .unwrap()
        .unwrap();

    state.scan_now().await.expect("rescan");
    assert_eq!(state.store.count().await.unwrap(), 13_220, "aucune perte");
    let scan_apres = state
        .store
        .get_scan(&MemberId("pur".into()))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scan_apres.status, ScanStatus::Complete);
    assert_ne!(
        scan_avant.scan_id, scan_apres.scan_id,
        "nouvelle génération de scan à chaque rescan"
    );
}

/// Purge par génération : un album supprimé côté membre disparaît de l'index
/// après rescan ; un album ajouté y apparaît (scan incrémental, issue #9).
#[tokio::test]
async fn ajout_et_suppression_cote_membre_refletes_apres_rescan() {
    let (state, stub_pur, _b, _c) = hub_3_instances().await;
    state.scan_now().await.unwrap();
    let pur = MemberId("pur".into());
    assert_eq!(state.store.count_member(&pur).await.unwrap(), 9);

    // Ajout d'un album (2 morceaux) + suppression d'un album (2 morceaux).
    stub_pur.add_album("al-3", "Album Trois", "ar-1", 2022, 2);
    stub_pur.remove_album("al-2");
    state.scan_now().await.unwrap();

    // 5 morceaux (inchangé) + 2 albums + 2 artistes = 9 entrées pour `pur`,
    // mais la composition a changé : so-4/so-5 (al-2) purgés, so-al-3-0/so-al-3-1 indexés.
    assert_eq!(state.store.count_member(&pur).await.unwrap(), 9);
    let entries = state.store.search("", 100).await.unwrap();
    let pur_entries: Vec<_> = entries.iter().filter(|e| e.member.0 == "pur").collect();
    assert!(pur_entries.iter().any(|e| e.local_id.0 == "so-al-3-0"));
    assert!(
        !pur_entries.iter().any(|e| e.local_id.0 == "so-4"),
        "so-4 purgé"
    );
    assert!(
        !pur_entries.iter().any(|e| e.local_id.0 == "so-5"),
        "so-5 purgé"
    );

    let scan = state.store.get_scan(&pur).await.unwrap().unwrap();
    assert_eq!(scan.status, ScanStatus::Complete);
}

/// Scan en échec définitif sur un membre : statut `failed`, **aucune purge**
/// (l'index reste un cache cohérent, invariant §5) ; les autres membres sont
/// quand même scannés. Au rescan suivant, le membre repart et termine.
#[tokio::test]
async fn scan_en_echec_ne_purge_pas_et_repart_au_prochain_scan() {
    let (state, stub_pur, _b, _c) = hub_3_instances().await;
    state.scan_now().await.unwrap();
    let pur = MemberId("pur".into());
    assert_eq!(state.store.count_member(&pur).await.unwrap(), 9);

    // Le membre `pur` répond 504 à tout (3 tentatives = échec définitif de la page 0).
    stub_pur.fail_first_n.store(3, Ordering::SeqCst);
    state.scan_now().await.unwrap(); // scan_all ne propage pas l'erreur du membre

    let scan = state.store.get_scan(&pur).await.unwrap().unwrap();
    assert_eq!(
        scan.status,
        ScanStatus::Failed,
        "scan en échec marqué failed"
    );
    assert_eq!(
        state.store.count_member(&pur).await.unwrap(),
        9,
        "aucune purge sur scan en échec : entrées conservées"
    );

    // Le membre revient : rescan réussi.
    state.scan_now().await.unwrap();
    let scan = state.store.get_scan(&pur).await.unwrap().unwrap();
    assert_eq!(scan.status, ScanStatus::Complete);
    assert_eq!(state.store.count_member(&pur).await.unwrap(), 9);
}
