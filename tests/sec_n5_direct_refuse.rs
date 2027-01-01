//! Tests de l'issue #58 (SEC-N5) — **aucun credential du compte de service
//! dans une URL remise au client**.
//!
//! Décision de revue (2026-12-13, ADR 0003 / architecture.md §2.4 révisé) :
//! en v1 le mode `direct` (302 signée vers le membre) est **refusé au
//! chargement du manifeste** tant qu'aucun membre ne sait vérifier le jeton
//! HMAC signé côté membre — l'URL de la 302 embarquerait sinon le
//! credential du compte de service (jeton perpétuel, invariants §2/§3).
//! Tout le flux est relayé via le Hub en v1.
//!
//! Critères couverts :
//! - refus au chargement d'un manifeste déclarant `transport = "direct"` ;
//! - aucune réponse de la facade ne contient de redirection (302) ni
//!   d'apiKey/u/s/t du compte de service — le flux est servi en relais (200).

use crate::common;

use subnet::app::AppState;
use subnet::registry::manifest::CredentialRef;
use subnet::registry::member::Transport;

use common::{alice_auth, build_state, http_no_redirect, spawn_hub, STUB_PASSWORD};

const ENV_NAS: &str = "SUBNET_N5_TEST_NAS_API_KEY";

/// Manifeste avec un membre `direct` → le chargement du Hub est **refusé**
/// (erreur explicite, sans secret), pas ignoré en silence.
#[tokio::test]
async fn transport_direct_refuse_au_chargement_du_hub() {
    let (stub_url, _stub) = common::spawn_stub(true).await;
    std::env::set_var(ENV_NAS, STUB_PASSWORD);
    let cfg = common::config_with_members(
        vec![common::manifest_member_transport(
            "nas",
            &stub_url,
            Transport::Direct,
            CredentialRef::ApiKey {
                env: ENV_NAS.to_string(),
            },
        )],
        "n5-direct",
        30,
    );
    let err = match AppState::build(cfg).await {
        Err(e) => e,
        Ok(_) => panic!("transport direct refusé au chargement (issue #58)"),
    };
    let msg = err.to_string();
    assert!(msg.contains("direct") && msg.contains("#58"), "{msg}");
    assert!(
        !msg.contains(STUB_PASSWORD),
        "pas de secret dans l'erreur : {msg}"
    );
}

/// En v1, la facade n'émet **aucune 302** : `stream`, `download` et
/// `getCoverArt` répondent 200 (relais via le Hub), sans header `Location`,
/// et aucune réponse ne contient le credential du compte de service.
#[tokio::test]
async fn aucune_302_ni_credential_du_compte_de_service_dans_les_reponses() {
    let (stub_url, _stub) = common::spawn_stub(true).await;
    std::env::set_var(ENV_NAS, STUB_PASSWORD);
    let cfg = common::config_with_members(
        vec![common::manifest_member(
            "nas",
            &stub_url,
            CredentialRef::ApiKey {
                env: ENV_NAS.to_string(),
            },
        )],
        "n5-relay",
        30,
    );
    let state = build_state(cfg).await;
    state.registry.refresh_health(&state.store).await;
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = alice_auth();

    for path in [
        format!("stream?id=nas.so-1&v=1.16.1&c=test&f=json&{auth}"),
        format!("download.view?id=nas.so-1&v=1.16.1&c=test&f=json&{auth}"),
        format!("getCoverArt?id=nas.al-1&v=1.16.1&c=test&f=json&{auth}"),
    ] {
        let resp = http.get(format!("{hub}/rest/{path}")).send().await.unwrap();
        assert_eq!(resp.status(), 200, "relais (v1) : 200, pas de 302 — {path}");
        assert!(
            resp.headers().get("location").is_none(),
            "aucune URL de redirection remise au client : {path}"
        );
        let body = resp.bytes().await.unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(
            !text.contains(STUB_PASSWORD),
            "le credential du compte de service fuit dans la réponse : {path}"
        );
    }

    // Le flux audio est bien servi (relais) de bout en bout.
    let resp = http
        .get(format!(
            "{hub}/rest/stream?id=nas.so-1&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.headers().get("content-type").unwrap(), "audio/mpeg");
    assert_eq!(
        &resp.bytes().await.unwrap()[..],
        b"SUBSONIC-STUB-AUDIO-so-1"
    );
}
