//! Tests dédiés de l'issue #13 ([D1] Pseudo-endpoints système) : un client
//! Subsonic standard se connecte au Hub sans erreur.
//!
//! Couvre les critères d'acceptation :
//! - `ping` répond `ok` avec `openSubsonic: true` (servi localement) ;
//! - `getLicense` répond `ok` avec une licence valide (servi localement,
//!   aucun membre contacté) ;
//! - l'authentification utilisateur du Hub fonctionne (token legacy `u`/`s`/`t`
//!   et `apiKey`) : séquence de connexion type Symfonium/Feishin
//!   (`ping` → `getLicense` → `getOpenSubsonicExtensions` → requête authentifiée)
//!   sans erreur ;
//! - codes d'erreur conformes à la spec : 401/code 40 sans credentials ou
//!   mauvais credentials, 400/code 10 paramètre requis manquant ou id invalide.

mod common;

use common::{
    auth_q, build_state, config_with_members, get_json, get_json_status, http_no_redirect,
    manifest_member, pure_credential, spawn_hub, spawn_stub, ALICE_PASS,
};

const ENV_NAS_PASSWORD: &str = "SUBNET_D1_TEST_NAS_PASSWORD";

/// Hub à un membre (stub Subsonic pur) + facade lancée.
async fn hub_running() -> (String, subnet::app::AppState) {
    let (stub_url, _stub) = spawn_stub(false).await;
    let cfg = config_with_members(
        vec![manifest_member(
            "nas",
            &stub_url,
            pure_credential(ENV_NAS_PASSWORD),
        )],
        "d1",
        30,
    );
    let state = build_state(cfg).await;
    state.registry.refresh_health(&state.store).await;
    let hub = spawn_hub(state.clone()).await;
    (hub, state)
}

/// Séquence de connexion d'un client Subsonic standard (Symfonium/Feishin) :
/// `ping` → `getLicense` → `getOpenSubsonicExtensions` → requête authentifiée
/// (`search3`) — tout répond `ok`, sans erreur.
#[tokio::test]
async fn client_standard_se_connecte_sans_erreur() {
    let (hub, state) = hub_running().await;
    state.scan_now().await.expect("scan initial");
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);
    let base = format!("{hub}/rest");

    // ping : ok + openSubsonic (servi localement par le Hub).
    let body = get_json(
        &http,
        &format!("{base}/ping.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    let sr = &body["subsonic-response"];
    assert_eq!(sr["status"], "ok");
    assert_eq!(sr["openSubsonic"], true);
    assert!(sr["serverVersion"].as_str().is_some_and(|v| !v.is_empty()));

    // getLicense : licence valide, servi localement (aucun membre contacté).
    let body = get_json(
        &http,
        &format!("{base}/getLicense.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(body["subsonic-response"]["license"]["valid"], true);

    // getOpenSubsonicExtensions : ok (liste vide, membre Subsonic pur).
    let body = get_json(
        &http,
        &format!("{base}/getOpenSubsonicExtensions.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");

    // Requête authentifiée quelconque : ok.
    let body = get_json(
        &http,
        &format!("{base}/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
}

/// Codes d'erreur conformes à la spec Subsonic : sans credentials → 401 code
/// 40 ; mauvais mot de passe → 401 code 40 ; paramètre `id` requis manquant →
/// 400 code 10 ; `id` non composé → 400 code 10.
#[tokio::test]
async fn codes_erreur_conformes_a_la_spec() {
    let (hub, _state) = hub_running().await;
    let http = http_no_redirect();
    let base = format!("{hub}/rest");

    // Sans aucun credential : 401, code Subsonic 40.
    let (status, body) = get_json_status(&http, &format!("{base}/ping.view?f=json")).await;
    assert_eq!(status, 401);
    assert_eq!(body["subsonic-response"]["status"], "failed");
    assert_eq!(body["subsonic-response"]["error"]["code"], 40);

    // Mauvais mot de passe (token t calculé avec le mauvais secret) : 401/40.
    let bad = auth_q("alice", "mauvais-mot-de-passe");
    let (status, body) = get_json_status(&http, &format!("{base}/ping.view?f=json&{bad}")).await;
    assert_eq!(status, 401);
    assert_eq!(body["subsonic-response"]["error"]["code"], 40);

    // `u` seul (sans s/t ni p ni apiKey) ne suffit jamais : 401/40.
    let (status, body) = get_json_status(&http, &format!("{base}/ping.view?f=json&u=alice")).await;
    assert_eq!(status, 401);
    assert_eq!(body["subsonic-response"]["error"]["code"], 40);

    // Paramètre `id` requis manquant (getAlbum) : 400, code 10.
    let auth = auth_q("alice", ALICE_PASS);
    let (status, body) =
        get_json_status(&http, &format!("{base}/getAlbum.view?f=json&{auth}")).await;
    assert_eq!(status, 400);
    assert_eq!(body["subsonic-response"]["error"]["code"], 10);

    // `id` non composé (sans provenance) : 400, code 10 — jamais d'ID « nu ».
    let (status, body) = get_json_status(
        &http,
        &format!("{base}/getAlbum.view?f=json&id=al-1&{auth}"),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["subsonic-response"]["error"]["code"], 10);
}
