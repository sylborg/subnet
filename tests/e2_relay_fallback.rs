//! Tests de l'issue #19 (E2) — **relais de repli**.
//!
//! Critères d'acceptation couverts :
//! - mode par membre (`direct`/`relay`) respecté quand le membre est disponible ;
//! - **bascule automatique redirection → relais**, sans intervention client,
//!   quand un membre déclaré `direct` est indisponible (sonde `ping` KO) :
//!   le Hub ne renvoie pas une 302 vers un membre qui ne répond plus, il
//!   proxifie le flux lui-même.

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use subnet::app::AppState;
use subnet::config::Config;
use subnet::registry::manifest::CredentialRef;
use subnet::registry::member::Transport;
use subnet::registry::status::MemberStatus;
use subnet::subsonic_stub;

use common::{alice_auth, build_state, http_no_redirect, spawn_hub};

const MEMBER_ID: &str = "nas";
const ENV_NAS_PASSWORD: &str = "SUBNET_E2_TEST_NAS_PASSWORD";

/// Hub à un membre (transport donné), santé rafraîchie.
async fn hub_one_member(transport: Transport) -> (String, Arc<subsonic_stub::StubState>, AppState) {
    let (stub_url, stub) = common::spawn_stub(false).await;
    let cfg: Config = common::config_with_members(
        vec![common::manifest_member_transport(
            MEMBER_ID,
            &stub_url,
            transport,
            CredentialRef::Password {
                env: ENV_NAS_PASSWORD.to_string(),
            },
        )],
        "e2",
        30,
    );
    std::env::set_var(ENV_NAS_PASSWORD, common::STUB_PASSWORD);
    let state = build_state(cfg).await;
    state.registry.refresh_health(&state.store).await;
    let hub = spawn_hub(state.clone()).await;
    (hub, stub, state)
}

/// Critère « mode par membre respecté » : membre `direct` disponible →
/// redirection 302 signée vers le membre (pas de relais).
#[tokio::test]
async fn mode_direct_respecte_quand_membre_disponible() {
    let (hub, _stub, state) = hub_one_member(Transport::Direct).await;
    assert_eq!(
        state.registry.members().await[0].status,
        MemberStatus::Degraded,
        "stub Subsonic pur : ping OK sans extensions → disponible (dégradé)"
    );
    let http = http_no_redirect();
    let resp = http
        .get(format!(
            "{hub}/rest/stream?id={MEMBER_ID}.so-1&v=1.16.1&c=test&f=json&{}",
            alice_auth()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 302, "membre direct disponible → 302 signée");
    assert!(resp
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .contains("subnetToken="));
}

/// Critère « mode par membre respecté » : membre `relay` (NAT) → le Hub
/// proxifie le flux (200), jamais de 302.
#[tokio::test]
async fn mode_relay_respecte() {
    let (hub, _stub, _state) = hub_one_member(Transport::Relay).await;
    let http = http_no_redirect();
    let resp = http
        .get(format!(
            "{hub}/rest/stream?id={MEMBER_ID}.so-2&v=1.16.1&c=test&f=json&{}",
            alice_auth()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        200,
        "membre relay → flux proxifié par le Hub"
    );
    assert_eq!(resp.headers().get("content-type").unwrap(), "audio/mpeg");
    assert_eq!(
        &resp.bytes().await.unwrap()[..],
        b"SUBSONIC-STUB-AUDIO-so-2"
    );
}

/// Critère « bascule redirection → relais sans intervention client » :
/// membre déclaré `direct` mais sonde `ping` KO (indisponible) → le Hub
/// bascule automatiquement en relais et sert le flux (200), au lieu d'envoyer
/// une 302 vers un membre qui ne répond plus.
#[tokio::test]
async fn bascule_302_vers_relais_quand_membre_direct_indisponible() {
    let (hub, stub, state) = hub_one_member(Transport::Direct).await;

    // Le membre répond d'abord (302), puis la sonde ping échoue : le membre
    // passe `down`. La panne simulée ne touche que `ping` : le flux reste
    // lisible via le Hub (sonde KO transitoire, membre encore joignable).
    stub.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    assert_eq!(
        state.registry.members().await[0].status,
        MemberStatus::Down,
        "ping KO → membre down"
    );

    let http = http_no_redirect();
    let resp = http
        .get(format!(
            "{hub}/rest/stream?id={MEMBER_ID}.so-1&v=1.16.1&c=test&f=json&{}",
            alice_auth()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        200,
        "bascule automatique : pas de 302 vers le membre down, flux relayé par le Hub"
    );
    assert_eq!(resp.headers().get("content-type").unwrap(), "audio/mpeg");
    assert_eq!(
        &resp.bytes().await.unwrap()[..],
        b"SUBSONIC-STUB-AUDIO-so-1"
    );

    // `download` suit la même bascule.
    let resp = http
        .get(format!(
            "{hub}/rest/download.view?id={MEMBER_ID}.so-1&v=1.16.1&c=test&f=json&{}",
            alice_auth()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "download bascule en relais aussi");
}

/// La bascule s'applique aussi aux pochettes (`getCoverArt`) : membre direct
/// down → image relayée par le Hub (200), pas de 302.
#[tokio::test]
async fn bascule_cover_art_vers_relais_quand_membre_direct_indisponible() {
    let (hub, stub, state) = hub_one_member(Transport::Direct).await;
    stub.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;

    let http = http_no_redirect();
    let resp = http
        .get(format!(
            "{hub}/rest/getCoverArt?id={MEMBER_ID}.al-1&v=1.16.1&c=test&f=json&{}",
            alice_auth()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "cover relayée, pas de 302");
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    assert!(resp.bytes().await.unwrap().starts_with(b"\x89PNG"));
}

/// Quand le membre redevient disponible, le mode `direct` reprend (302) :
/// la bascule est réversible, pilotée par la santé du membre.
#[tokio::test]
async fn bascule_reversible_quand_membre_redevient_disponible() {
    let (hub, stub, state) = hub_one_member(Transport::Direct).await;
    let http = http_no_redirect();
    let url = format!(
        "{hub}/rest/stream?id={MEMBER_ID}.so-1&v=1.16.1&c=test&f=json&{}",
        alice_auth()
    );

    stub.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let resp = http.get(&url).send().await.unwrap();
    assert_eq!(resp.status(), 200, "membre down → relais");

    stub.fail_ping.store(false, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let resp = http.get(&url).send().await.unwrap();
    assert_eq!(resp.status(), 302, "membre revenu → 302 signée de nouveau");
}
