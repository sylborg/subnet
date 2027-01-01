//! Tests dédiés de l'issue #17 ([D5] Dégradation des capacités) : la facade
//! n'expose une extension que si les membres **sains** la couvrent ; sinon
//! réponse « non supporté » propre (501/code 0), sans jamais appeler un
//! membre hors de ses capacités annoncées (invariant §4).
//!
//! Matrice capacités ↔ endpoints testée sur un cluster **hétérogène** :
//! `open` (stub OpenSubsonic : annonce songLyrics, transcoding,
//! apiKeyAuthentication, formPost) et `pur` (stub Subsonic pur, rôle du
//! serveur hétérogène type Gonic sans annonce — noyau 1.13+ seul).
//!
//! - les deux up : `getOpenSubsonicExtensions` = union (songLyrics présent),
//!   `getLyricsBySongId` servie (proxy vers `open`), endpoints noyau OK ;
//! - `open` down : plus aucune extension annoncée, `getLyricsBySongId` → 501/code 0
//!   propre et **aucun appel** getLyricsBySongId vers `pur`, endpoints noyau
//!   toujours servis (dégradation propre) ;
//! - cluster 100% Subsonic pur : extensions vides, `getLyricsBySongId` 501,
//!   noyau toujours servi.

use crate::common;

use std::sync::atomic::Ordering;

use subnet::registry::member::Transport;

use common::{
    get_json, get_json_status, http_no_redirect, hub_scanned, manifest_member, open_credential,
    pure_credential, rest, spawn_stub,
};

const ENV_OPEN: &str = "SUBNET_D5_TEST_OPEN_API_KEY";
const ENV_PUR: &str = "SUBNET_D5_TEST_PUR_PASSWORD";
const ENV_O1: &str = "SUBNET_D5_TEST_O1_API_KEY";
const ENV_O2: &str = "SUBNET_D5_TEST_O2_API_KEY";

fn extensions(body: &serde_json::Value) -> Vec<String> {
    body["subsonic-response"]["openSubsonicExtensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_string())
        .collect()
}

/// Matrice, les deux membres up : la facade annonce l'union des extensions
/// des membres sains (songLyrics, transcoding, apiKeyAuthentication, formPost) ;
/// `getLyricsBySongId` est servie (proxy vers `open`) ; les endpoints noyau
/// (search3, getArtists, getCoverArt) répondent ok.
#[tokio::test]
async fn matrice_extensions_union_des_membres_sains_et_songlyrics_servie() {
    let (hub, _state, stub_open, stub_pur) =
        common::hub_open_pur_scanned(ENV_OPEN, ENV_PUR, Transport::Relay, "d5").await;
    let http = http_no_redirect();

    // getOpenSubsonicExtensions = union des membres sains.
    let body = get_json(&http, &rest(&hub, "getOpenSubsonicExtensions", "")).await;
    let exts = extensions(&body);
    for attendu in [
        "songLyrics",
        "transcoding",
        "apiKeyAuthentication",
        "formPost",
    ] {
        assert!(
            exts.contains(&attendu.to_string()),
            "{attendu} annoncé: {exts:?}"
        );
    }

    // getLyricsBySongId couverte → servie (proxy vers open).
    let body = get_json(&http, &rest(&hub, "getLyricsBySongId", "id=open.so-1")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert!(stub_open
        .called_endpoints()
        .contains(&"getLyricsBySongId".to_string()));

    // Endpoints noyau : ok même hétérogènes.
    let body = get_json(&http, &rest(&hub, "search3", "query=love")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let body = get_json(&http, &rest(&hub, "getArtists", "")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    // getCoverArt (noyau) : relais via le Hub en v1 (issue #58, pas de 302).
    let resp = http
        .get(rest(&hub, "getCoverArt", "id=open.al-1"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.headers().get("location").is_none());

    // Aucun appel hors noyau vers le membre pur (il n'annonce rien).
    for ep in stub_pur.called_endpoints() {
        assert!(
            [
                "ping",
                "getOpenSubsonicExtensions",
                "getArtists",
                "getAlbumList2",
                "getAlbum"
            ]
            .contains(&ep.as_str()),
            "appel hors noyau vers le membre pur: {ep}"
        );
    }
}

/// Matrice, `open` down : la facade n'annonce **plus** songLyrics (le membre pur
/// n'annonce aucune extension) ; `getLyricsBySongId` → 501/code 0 propre et aucun
/// appel getLyricsBySongId vers `pur` ; les endpoints noyau continuent de répondre
/// (dégradation propre, invariant §4).
#[tokio::test]
async fn matrice_open_down_plus_d_extensions_et_songlyrics_501_propre() {
    let (hub, state, stub_open, stub_pur) =
        common::hub_open_pur_scanned(ENV_OPEN, ENV_PUR, Transport::Relay, "d5").await;
    let http = http_no_redirect();

    // `open` tombe.
    stub_open.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let calls_pur_avant = stub_pur.called_endpoints().len();

    // Plus aucune extension annoncée (pur seul, Subsonic pur).
    let body = get_json(&http, &rest(&hub, "getOpenSubsonicExtensions", "")).await;
    assert_eq!(
        body["subsonic-response"]["openSubsonicExtensions"],
        serde_json::json!([]),
        "open down → plus d'extensions annoncées"
    );

    // getLyricsBySongId non couverte → 501/code 0 propre.
    let (status, body) =
        get_json_status(&http, &rest(&hub, "getLyricsBySongId", "id=open.so-1")).await;
    assert_eq!(status, 501);
    assert_eq!(body["subsonic-response"]["status"], "failed");
    assert_eq!(body["subsonic-response"]["error"]["code"], 0);
    assert!(
        !stub_pur
            .called_endpoints()
            .iter()
            .any(|e| e == "getLyricsBySongId"),
        "aucun appel getLyricsBySongId vers le membre pur (hors capacité)"
    );
    assert_eq!(stub_pur.called_endpoints().len(), calls_pur_avant);

    // Noyau toujours servi depuis l'index / le membre restant.
    let body = get_json(&http, &rest(&hub, "search3", "query=love")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap();
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0]["id"], "pur.so-1", "représentant basculé sur pur");
}

/// Matrice, repli : `o1` (propriétaire de l'id) est down mais `o2` couvre
/// `songLyrics` → l'extension **reste annoncée** (union des membres sains) et
/// `getLyricsBySongId` est servie par `o2` ; aucun appel n'est adressé à `o1` ;
/// le noyau continue de répondre (dégradation propre, invariant §4).
#[tokio::test]
async fn matrice_repli_membre_couvrant_down_songlyrics_servie_par_l_autre() {
    let (url_o1, stub_o1) = spawn_stub(true).await;
    let (url_o2, stub_o2) = spawn_stub(true).await;
    let members = vec![
        manifest_member("o1", &url_o1, open_credential(ENV_O1)),
        manifest_member("o2", &url_o2, open_credential(ENV_O2)),
    ];
    let (hub, state) = hub_scanned(members, "d5-repli").await;
    let http = http_no_redirect();

    // `o1` tombe.
    stub_o1.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let calls_o1_avant = stub_o1.called_endpoints().len();

    // L'extension reste annoncée : `o2` la couvre.
    let body = get_json(&http, &rest(&hub, "getOpenSubsonicExtensions", "")).await;
    let exts = extensions(&body);
    assert!(exts.contains(&"songLyrics".to_string()), "{exts:?}");

    // getLyricsBySongId id=o1.so-1 → repli sur o2, 200 ok.
    let body = get_json(&http, &rest(&hub, "getLyricsBySongId", "id=o1.so-1")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert!(stub_o2
        .called_endpoints()
        .contains(&"getLyricsBySongId".to_string()));
    assert_eq!(
        stub_o1.called_endpoints().len(),
        calls_o1_avant,
        "aucun appel adressé au membre down"
    );

    // Noyau toujours servi.
    let body = get_json(&http, &rest(&hub, "getArtists", "")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
}

/// Cluster 100% Subsonic pur (rôle Gonic sans annonce) : extensions vides,
/// getLyricsBySongId 501 propre, noyau servi.
#[tokio::test]
async fn matrice_cluster_pur_uniquement_noyau_seul() {
    let (url_pur, stub_pur) = spawn_stub(false).await;
    let members = vec![manifest_member("pur", &url_pur, pure_credential(ENV_PUR))];
    let (hub, _state) = hub_scanned(members, "d5-pur").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getOpenSubsonicExtensions", "")).await;
    assert_eq!(
        body["subsonic-response"]["openSubsonicExtensions"],
        serde_json::json!([])
    );

    let (status, body) =
        get_json_status(&http, &rest(&hub, "getLyricsBySongId", "id=pur.so-1")).await;
    assert_eq!(status, 501);
    assert_eq!(body["subsonic-response"]["error"]["code"], 0);
    assert!(!stub_pur
        .called_endpoints()
        .contains(&"getLyricsBySongId".to_string()));

    // Noyau OK.
    let body = get_json(
        &http,
        &rest(&hub, "getAlbumList2", "type=alphabeticalByName"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["albumList2"]["album"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
