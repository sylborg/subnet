//! Tests dédiés de l'issue #15 ([D3] Recherche fédérée search3) : recherche
//! artiste/album/morceau **dans l'index global**, résultats dédoublonnés par
//! groupe de réconciliation (MBID puis heuristique), provenance visible
//! (IDs composés), latence de l'index (aucun membre contacté).
//!
//! Couvre les critères d'acceptation :
//! - recherche cluster < 200 ms (mesuré sur la facade, 2 membres scannés) ;
//! - doublons inter-membres fusionnés (mêmes contenus sur m1 et m2 →
//!   1 résultat, pas 2) ;
//! - provenance visible : les IDs sont composés `membre.idLocal` ;
//! - artistes et albums rendus navigables (IDs composés, pas de noms seuls) ;
//! - membre down : search3 répond depuis l'index, aucun appel ne lui est
//!   adressé, l'occurrence représentative bascule sur le membre sain.

use crate::common;

use std::time::Instant;

use serde_json::Value;

use common::{get_json, http_no_redirect, rest};

const ENV_A: &str = "SUBNET_D3_TEST_A_PASSWORD";
const ENV_B: &str = "SUBNET_D3_TEST_B_PASSWORD";

/// `search3?query=love` : le morceau « Love Song » est présent sur m1 ET m2
/// (même MBID) → **1** résultat, pas 2, avec provenance `m1.so-1` (membre
/// en clair dans l'ID composé).
#[tokio::test]
async fn search3_deduplique_les_doublons_inter_membres_par_mbid() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d3").await;
    let http = http_no_redirect();

    let body = get_json(
        &http,
        &rest(
            &hub,
            "search3",
            "query=love&artistCount=20&albumCount=20&songCount=20",
        ),
    )
    .await;
    let sr = &body["subsonic-response"]["searchResult3"];
    let songs = sr["song"].as_array().unwrap();
    assert_eq!(songs.len(), 1, "doublon MBID fusionné: {songs:?}");
    assert_eq!(songs[0]["id"], "m1.so-1", "provenance visible (ID composé)");
    assert_eq!(songs[0]["title"], "Love Song");
    assert_eq!(songs[0]["musicBrainzId"], "mbid-song-1");
    assert_eq!(songs[0]["albumId"], "m1.al-1");
    assert_eq!(songs[0]["parent"], "m1.al-1");
    assert_eq!(songs[0]["artist"], "Artiste A");
}

/// `search3?query=` (vide) : tout le cluster, réparti par kind et dédoublonné :
/// 2 artistes, 2 albums, 5 morceaux (et non 4/4/10 avec les doublons m1+m2).
/// Les artistes et albums sont rendus avec des IDs composés (navigables).
#[tokio::test]
async fn search3_requete_vide_retourne_les_3_kinds_dedupliques() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d3").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "search3", "query=")).await;
    let sr = &body["subsonic-response"]["searchResult3"];
    let artists = sr["artist"].as_array().unwrap();
    let albums = sr["album"].as_array().unwrap();
    let songs = sr["song"].as_array().unwrap();
    assert_eq!(artists.len(), 2, "2 artistes dédoublonnés: {artists:?}");
    assert_eq!(albums.len(), 2, "2 albums dédoublonnés: {albums:?}");
    assert_eq!(songs.len(), 5, "5 morceaux dédoublonnés: {songs:?}");
    // Navigables : IDs composés partout.
    for a in artists.iter().chain(albums.iter()) {
        assert!(a["id"].as_str().unwrap().contains('.'), "{a}");
    }
    // Un artiste matché par son nom : query=artiste → artiste + ses albums/morceaux.
    let body = get_json(&http, &rest(&hub, "search3", "query=Artiste%20B")).await;
    let sr = &body["subsonic-response"]["searchResult3"];
    assert_eq!(sr["artist"].as_array().unwrap().len(), 1);
    assert_eq!(sr["artist"][0]["id"], "m1.ar-2");
    assert_eq!(
        sr["album"].as_array().unwrap().len(),
        1,
        "Album Deux matche par artiste"
    );
    assert_eq!(sr["album"][0]["id"], "m1.al-2");
    assert_eq!(sr["song"].as_array().unwrap().len(), 2, "Two + Cinq");
}

/// Limites `artistCount`/`albumCount`/`songCount` respectées.
#[tokio::test]
async fn search3_respecte_les_limites_de_counts() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d3").await;
    let http = http_no_redirect();

    let body = get_json(
        &http,
        &rest(
            &hub,
            "search3",
            "query=&artistCount=1&albumCount=1&songCount=2",
        ),
    )
    .await;
    let sr = &body["subsonic-response"]["searchResult3"];
    assert_eq!(sr["artist"].as_array().unwrap().len(), 1);
    assert_eq!(sr["album"].as_array().unwrap().len(), 1);
    assert_eq!(sr["song"].as_array().unwrap().len(), 2);
}

/// **Critère perf « recherche cluster < 200 ms »** : la requête facade search3
/// sur 2 membres scannés répond en moins de 200 ms (index local, aucun appel
/// réseau vers les membres).
#[tokio::test]
async fn search3_cluster_en_moins_de_200_ms() {
    let (hub, _state, stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d3").await;
    let http = http_no_redirect();

    let calls: Vec<usize> = stubs.iter().map(|s| s.called_endpoints().len()).collect();
    let start = Instant::now();
    let body = get_json(&http, &rest(&hub, "search3", "query=")).await;
    let elapsed = start.elapsed();
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert!(
        elapsed < std::time::Duration::from_millis(200),
        "search3 cluster en {elapsed:?} (critère < 200 ms)"
    );
    // Aucun appel aux membres pendant la recherche : l'index suffit.
    for (stub, avant) in stubs.iter().zip(calls) {
        assert_eq!(stub.called_endpoints().len(), avant);
    }
}

/// Membre down : search3 répond depuis l'index sans contacter le membre down,
/// et l'occurrence représentative bascule sur le membre sain.
#[tokio::test]
async fn search3_repond_depuis_l_index_quand_un_membre_est_down() {
    let (hub, state, stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d3").await;
    let http = http_no_redirect();

    // m1 tombe.
    stubs[0]
        .fail_ping
        .store(true, std::sync::atomic::Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let calls_a = stubs[0].called_endpoints().len();

    let body = get_json(&http, &rest(&hub, "search3", "query=love")).await;
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap();
    assert_eq!(songs.len(), 1, "toujours 1 résultat (m2 sain)");
    assert_eq!(
        songs[0]["id"], "m2.so-1",
        "occurrence représentative basculée sur le membre sain"
    );
    assert_eq!(
        stubs[0].called_endpoints().len(),
        calls_a,
        "aucun appel au membre down pendant la recherche"
    );
}

/// Recherche sans résultat : `ok` avec listes vides (pas d'erreur).
#[tokio::test]
async fn search3_sans_resultat_repond_ok_vide() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d3").await;
    let http = http_no_redirect();
    let body: Value = get_json(&http, &rest(&hub, "search3", "query=zzzz-introuvable")).await;
    let sr = &body["subsonic-response"]["searchResult3"];
    assert_eq!(sr["artist"], serde_json::json!([]));
    assert_eq!(sr["album"], serde_json::json!([]));
    assert_eq!(sr["song"], serde_json::json!([]));
}
