//! Tests dédiés de l'issue #17 ([D5] Dégradation des capacités) : la facade
//! n'expose une extension que si les membres **sains** la couvrent ; sinon
//! réponse « non supporté » propre (501/code 0), sans jamais appeler un
//! membre hors de ses capacités annoncées (invariant §4).
//!
//! Matrice capacités ↔ endpoints testée sur un cluster **hétérogène** :
//! `open` (stub OpenSubsonic : annonce lyrics, transcoding,
//! apiKeyAuthentication, formPost) et `pur` (stub Subsonic pur, rôle du
//! serveur hétérogène type Gonic sans annonce — noyau 1.13+ seul).
//!
//! - les deux up : `getOpenSubsonicExtensions` = union (lyrics présent),
//!   `getLyrics` servie (proxy vers `open`), endpoints noyau OK ;
//! - `open` down : plus aucune extension annoncée, `getLyrics` → 501/code 0
//!   propre et **aucun appel** getLyrics vers `pur`, endpoints noyau
//!   toujours servis (dégradation propre) ;
//! - cluster 100% Subsonic pur : extensions vides, `getLyrics` 501,
//!   noyau toujours servi.

mod common;

use std::sync::atomic::Ordering;

use subnet::app::AppState;
use subnet::subsonic_stub;

use common::{
    auth_q, build_state, config_with_members, get_json, get_json_status, http_no_redirect,
    manifest_member, open_credential, pure_credential, spawn_hub, spawn_stub, ALICE_PASS,
};

const ENV_OPEN: &str = "SUBNET_D5_TEST_OPEN_API_KEY";
const ENV_PUR: &str = "SUBNET_D5_TEST_PUR_PASSWORD";

/// Cluster hétérogène {open (OpenSubsonic), pur (Subsonic pur)}, tous deux
/// sains, index rempli, facade lancée.
async fn hub_heterogene() -> (
    String,
    AppState,
    std::sync::Arc<subsonic_stub::StubState>,
    std::sync::Arc<subsonic_stub::StubState>,
) {
    let (url_open, stub_open) = spawn_stub(true).await;
    let (url_pur, stub_pur) = spawn_stub(false).await;
    let members = vec![
        manifest_member("open", &url_open, open_credential(ENV_OPEN)),
        manifest_member("pur", &url_pur, pure_credential(ENV_PUR)),
    ];
    let state = build_state(config_with_members(members, "d5", 30)).await;
    state.registry.refresh_health(&state.store).await;
    state.scan_now().await.expect("scan initial");
    let hub = spawn_hub(state.clone()).await;
    (hub, state, stub_open, stub_pur)
}

fn extensions(body: &serde_json::Value) -> Vec<String> {
    body["subsonic-response"]["openSubsonicExtensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap().to_string())
        .collect()
}

/// Matrice, les deux membres up : la facade annonce l'union des extensions
/// des membres sains (lyrics, transcoding, apiKeyAuthentication, formPost) ;
/// `getLyrics` est servie (proxy vers `open`) ; les endpoints noyau
/// (search3, getArtists, getCoverArt) répondent ok.
#[tokio::test]
async fn matrice_extensions_union_des_membres_sains_et_lyrics_servie() {
    let (hub, _state, stub_open, stub_pur) = hub_heterogene().await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    // getOpenSubsonicExtensions = union des membres sains.
    let body = get_json(
        &http,
        &format!("{hub}/rest/getOpenSubsonicExtensions.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    let exts = extensions(&body);
    for attendu in ["lyrics", "transcoding", "apiKeyAuthentication", "formPost"] {
        assert!(
            exts.contains(&attendu.to_string()),
            "{attendu} annoncé: {exts:?}"
        );
    }

    // getLyrics couverte → servie (proxy vers open).
    let body = get_json(
        &http,
        &format!("{hub}/rest/getLyrics.view?id=open.so-1&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert!(stub_open
        .called_endpoints()
        .contains(&"getLyrics".to_string()));

    // Endpoints noyau : ok même hétérogènes.
    let body = get_json(
        &http,
        &format!("{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let body = get_json(
        &http,
        &format!("{hub}/rest/getArtists.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    // getCoverArt (noyau) : 302 signée vers un membre direct.
    let resp = http
        .get(format!(
            "{hub}/rest/getCoverArt?id=open.al-1&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 307);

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

/// Matrice, `open` down : la facade n'annonce **plus** lyrics (le membre pur
/// n'annonce aucune extension) ; `getLyrics` → 501/code 0 propre et aucun
/// appel getLyrics vers `pur` ; les endpoints noyau continuent de répondre
/// (dégradation propre, invariant §4).
#[tokio::test]
async fn matrice_open_down_plus_d_extensions_et_lyrics_501_propre() {
    let (hub, state, stub_open, stub_pur) = hub_heterogene().await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    // `open` tombe.
    stub_open.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let calls_pur_avant = stub_pur.called_endpoints().len();

    // Plus aucune extension annoncée (pur seul, Subsonic pur).
    let body = get_json(
        &http,
        &format!("{hub}/rest/getOpenSubsonicExtensions.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(
        body["subsonic-response"]["openSubsonicExtensions"],
        serde_json::json!([]),
        "open down → plus d'extensions annoncées"
    );

    // getLyrics non couverte → 501/code 0 propre.
    let (status, body) = get_json_status(
        &http,
        &format!("{hub}/rest/getLyrics.view?id=open.so-1&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(status, 501);
    assert_eq!(body["subsonic-response"]["status"], "failed");
    assert_eq!(body["subsonic-response"]["error"]["code"], 0);
    assert!(
        !stub_pur.called_endpoints().iter().any(|e| e == "getLyrics"),
        "aucun appel getLyrics vers le membre pur (hors capacité)"
    );
    assert_eq!(stub_pur.called_endpoints().len(), calls_pur_avant);

    // Noyau toujours servi depuis l'index / le membre restant.
    let body = get_json(
        &http,
        &format!("{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap();
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0]["id"], "pur.so-1", "représentant basculé sur pur");
}

/// Cluster 100% Subsonic pur (rôle Gonic sans annonce) : extensions vides,
/// getLyrics 501 propre, noyau servi.
#[tokio::test]
async fn matrice_cluster_pur_uniquement_noyau_seul() {
    let (url_pur, stub_pur) = spawn_stub(false).await;
    let members = vec![manifest_member("pur", &url_pur, pure_credential(ENV_PUR))];
    let state = build_state(config_with_members(members, "d5-pur", 30)).await;
    state.registry.refresh_health(&state.store).await;
    state.scan_now().await.unwrap();
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    let body = get_json(
        &http,
        &format!("{hub}/rest/getOpenSubsonicExtensions.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(
        body["subsonic-response"]["openSubsonicExtensions"],
        serde_json::json!([])
    );

    let (status, body) = get_json_status(
        &http,
        &format!("{hub}/rest/getLyrics.view?id=pur.so-1&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(status, 501);
    assert_eq!(body["subsonic-response"]["error"]["code"], 0);
    assert!(!stub_pur
        .called_endpoints()
        .contains(&"getLyrics".to_string()));

    // Noyau OK.
    let body = get_json(
        &http,
        &format!(
            "{hub}/rest/getAlbumList2.view?type=alphabeticalByName&v=1.16.1&c=test&f=json&{auth}"
        ),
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
