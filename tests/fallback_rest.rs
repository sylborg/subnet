//! Fallback `/rest/*` : un endpoint inconnu répond en erreur Subsonic JSON
//! propre (lisible par les clients), jamais en 404 HTML d'axum — et il
//! reste soumis à l'authentification (401 sans credentials).

use crate::common;

use common::*;

#[tokio::test]
async fn rest_inconnu_renvoie_erreur_subsonic_json_et_reste_soumis_a_auth() {
    let (stub_url, _stub) = spawn_stub(false).await;
    let cfg = config_with_members(
        vec![manifest_member(
            "stub",
            &stub_url,
            pure_credential("FALLBACK_PWD"),
        )],
        "fallback",
        3600,
    );
    let state = build_state(cfg).await;
    state.registry.refresh_health(&state.store).await;
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();

    // Endpoint non servi par la facade, AVEC auth valide :
    // JSON subsonic-response status=failed (et pas de 404 HTML, sinon
    // resp.json() aurait paniqué dans get_json_status).
    let q = auth_q("alice", ALICE_PASS);
    let url = format!("{hub}/rest/getChatMessages.view?f=json&v=1.16.1&c=test&{q}");
    let (status, body) = get_json_status(&http, &url).await;
    assert_ne!(status, 404, "pas de 404 nu : {url}");
    assert_eq!(body["subsonic-response"]["status"], "failed");
    assert_eq!(body["subsonic-response"]["error"]["code"], 0);

    // Même endpoint SANS auth -> 401 code 40 (le fallback passe par require_auth).
    let url = format!("{hub}/rest/getChatMessages.view?f=json");
    let (status, body) = get_json_status(&http, &url).await;
    assert_eq!(status, 401);
    assert_eq!(body["subsonic-response"]["error"]["code"], 40);

    // Un endpoint servi continue de marcher (pas intercepté par le fallback).
    let url = format!("{hub}/rest/ping.view?f=json&v=1.16.1&c=test&{q}");
    let body = get_json(&http, &url).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
}
