//! Tests de l'issue #21 (E4) — **fallback multi-instances** du flux audio.
//!
//! Un même contenu (même MBID) est présent sur deux membres (`m1`, `m2`) :
//! si l'instance source est coupée, le flux bascule sur l'alternative —
//! sans changer la sémantique de la requête (même contenu, même utilisateur,
//! invariant §6).
//!
//! Critère d'acceptation couvert : test avec l'instance source coupée
//! pendant la lecture → le flux est servi par l'autre membre.

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use subnet::app::AppState;
use subnet::registry::manifest::CredentialRef;
use subnet::registry::member::Transport;
use subnet::registry::status::MemberStatus;
use subnet::subsonic_stub;

use common::{alice_auth, build_state, http_no_redirect, spawn_hub};

const ENV_M1: &str = "SUBNET_E4_TEST_M1_PASSWORD";
const ENV_M2: &str = "SUBNET_E4_TEST_M2_PASSWORD";

/// Deux stubs Subsonic purs (m1 direct, m2 avec le transport donné), même
/// catalogue en dur (mêmes MBID → mêmes groupes de réconciliation), index
/// rempli, santé rafraîchie, facade lancée.
async fn hub_two_stubs(
    transport_m2: Transport,
    tag: &str,
) -> (
    String,
    AppState,
    Vec<Arc<subsonic_stub::StubState>>,
    Vec<String>,
) {
    let (url_m1, stub_m1) = common::spawn_stub(false).await;
    let (url_m2, stub_m2) = common::spawn_stub(false).await;
    std::env::set_var(ENV_M1, common::STUB_PASSWORD);
    std::env::set_var(ENV_M2, common::STUB_PASSWORD);
    let members = vec![
        common::manifest_member_transport(
            "m1",
            &url_m1,
            Transport::Direct,
            CredentialRef::Password {
                env: ENV_M1.to_string(),
            },
        ),
        common::manifest_member_transport(
            "m2",
            &url_m2,
            transport_m2,
            CredentialRef::Password {
                env: ENV_M2.to_string(),
            },
        ),
    ];
    let cfg = common::config_with_members(members, tag, 30);
    let state = build_state(cfg).await;
    state.registry.refresh_health(&state.store).await;
    state.scan_now().await.expect("scan initial");
    let hub = spawn_hub(state.clone()).await;
    (hub, state, vec![stub_m1, stub_m2], vec![url_m1, url_m2])
}

/// URL du membre `id` dans le registre.
async fn member_url(state: &AppState, id: &str) -> String {
    state
        .registry
        .members()
        .await
        .into_iter()
        .find(|m| m.id.0 == id)
        .expect("membre dans le registre")
        .url
}

/// `stream?id=<membre>.so-1` sur le hub, retourne (status, location éventuelle, body).
async fn stream_so1(hub: &str, id: &str) -> (u16, Option<String>, Vec<u8>) {
    let http = http_no_redirect();
    let resp = http
        .get(format!(
            "{hub}/rest/stream?id={id}&v=1.16.1&c=test&f=json&{}",
            alice_auth()
        ))
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let location = resp
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = resp.bytes().await.unwrap().to_vec();
    (status, location, body)
}

/// Les deux membres ont indexé `so-1` (même MBID → même groupe de
/// réconciliation) : deux occurrences requêtables.
#[tokio::test]
async fn doublon_indexe_sur_les_deux_membres() {
    let (_hub, state, _stubs, _urls) = hub_two_stubs(Transport::Direct, "e4a").await;
    let occ = state
        .query
        .occurrences_of(&"m1.so-1".parse().unwrap())
        .await
        .expect("so-1 connu de l'index");
    assert_eq!(occ.len(), 2, "so-1 présent sur m1 et m2");
    let mut members: Vec<&str> = occ.iter().map(|e| e.member.0.as_str()).collect();
    members.sort_unstable();
    assert_eq!(members, vec!["m1", "m2"]);
}

/// Tant que les deux membres sont up, l'occurrence représentative (ordre du
/// manifeste : m1) sert le flux, quel que soit le membre de l'id demandé.
#[tokio::test]
async fn source_representative_quand_tous_disponibles() {
    let (hub, state, _stubs, _urls) = hub_two_stubs(Transport::Direct, "e4b").await;
    let url_m1 = member_url(&state, "m1").await;

    for id in ["m1.so-1", "m2.so-1"] {
        let (status, location, _body) = stream_so1(&hub, id).await;
        assert_eq!(status, 302, "membres up → 302 signée (id={id})");
        let location = location.unwrap();
        assert!(
            location.starts_with(&format!("{url_m1}/rest/stream")),
            "occurrence représentative = m1 (ordre du manifeste) : {location}"
        );
        assert!(location.contains("id=so-1"));
    }
}

/// **Critère E4** : instance source coupée (`m1` down) + doublon sur `m2`
/// → le flux bascule sur l'alternative (302 vers `m2`), et le client suit
/// la 302 jusqu'au flux audio.
#[tokio::test]
async fn bascule_sur_alternative_quand_source_coupee() {
    let (hub, state, stubs, _urls) = hub_two_stubs(Transport::Direct, "e4c").await;
    let url_m1 = member_url(&state, "m1").await;
    let url_m2 = member_url(&state, "m2").await;

    // Source encore up : 302 vers m1.
    let (status, location, _) = stream_so1(&hub, "m1.so-1").await;
    assert_eq!(status, 302);
    assert!(location
        .unwrap()
        .starts_with(&format!("{url_m1}/rest/stream")));

    // Coupure de l'instance source (sonde ping KO → m1 down).
    stubs[0].fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    // NB : `registry.members()` vient d'un HashMap → ordre non déterministe,
    // on cherche le membre par id (pas d'index [0]).
    let m1 = state
        .registry
        .members()
        .await
        .into_iter()
        .find(|m| m.id.0 == "m1")
        .expect("m1 dans le registre");
    assert_eq!(m1.status, MemberStatus::Down);

    // Le flux demandé sur l'id de m1 bascule sur m2 (membre du même groupe).
    let (status, location, _) = stream_so1(&hub, "m1.so-1").await;
    assert_eq!(status, 302, "m2 est direct et up → 302 signée vers m2");
    let location = location.expect("302");
    assert!(
        location.starts_with(&format!("{url_m2}/rest/stream")),
        "bascule sur l'alternative m2 : {location}"
    );
    assert!(location.contains("id=so-1"), "même contenu : {location}");
    assert!(location.contains("subnetToken="), "302 signée : {location}");

    // Le client standard suit la 302 et lit le flux sur m2.
    let http = http_no_redirect();
    let resp = http.get(&location).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("content-type").unwrap(), "audio/mpeg");
    assert_eq!(
        &resp.bytes().await.unwrap()[..],
        b"SUBSONIC-STUB-AUDIO-so-1"
    );

    // L'inverse aussi : id de m2 demandée pendant que m1 est down → m2.
    let (status, location, _) = stream_so1(&hub, "m2.so-1").await;
    assert_eq!(status, 302);
    assert!(location
        .unwrap()
        .starts_with(&format!("{url_m2}/rest/stream")));
}

/// Variante : l'alternative est en `relay` (NAT) → bascule sur m2 en relais,
/// le Hub proxifie le flux de l'alternative (200, pas de 302).
#[tokio::test]
async fn bascule_sur_alternative_relay_quand_source_coupee() {
    let (hub, state, stubs, _urls) = hub_two_stubs(Transport::Relay, "e4d").await;

    stubs[0].fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;

    let (status, location, body) = stream_so1(&hub, "m1.so-1").await;
    assert_eq!(
        status, 200,
        "alternative m2 en relay → flux proxifié par le Hub"
    );
    assert!(location.is_none(), "pas de 302 en relais");
    assert_eq!(&body[..], b"SUBSONIC-STUB-AUDIO-so-1");
}

/// Tous les membres du groupe down : repli sur le membre propriétaire de
/// l'id, et le routeur tente quand même le relais (issue #19) plutôt qu'un
/// 503 — la sonde peut être en panne fausse pendant que le flux passe encore.
#[tokio::test]
async fn tous_down_repli_proprietaire_et_relais_tente() {
    let (hub, state, stubs, _urls) = hub_two_stubs(Transport::Direct, "e4e").await;

    for stub in &stubs {
        stub.fail_ping.store(true, Ordering::SeqCst);
    }
    state.registry.refresh_health(&state.store).await;
    assert!(state
        .registry
        .members()
        .await
        .iter()
        .all(|m| m.status == MemberStatus::Down));

    // Repli sur m1 (propriétaire de l'id) ; m1 direct+down → relais tenté ;
    // le stub répond encore au flux (seul ping est coupé) → 200.
    let (status, location, body) = stream_so1(&hub, "m1.so-1").await;
    assert_eq!(status, 200, "relais tenté malgré le statut down");
    assert!(location.is_none());
    assert_eq!(&body[..], b"SUBSONIC-STUB-AUDIO-so-1");
}
