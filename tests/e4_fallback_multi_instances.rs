//! Tests de l'issue #21 (E4) — **fallback multi-instances** du flux audio.
//!
//! Un même contenu (même MBID) est présent sur deux membres (`m1`, `m2`) :
//! si l'instance source est coupée, le flux bascule sur l'alternative —
//! sans changer la sémantique de la requête (même contenu, même utilisateur,
//! invariant §6). En v1 le flux est relayé via le Hub (issue #58) ; le
//! membre effectivement servi est vérifié sur les requêtes reçues par
//! chaque stub.
//!
//! Critère d'acceptation couvert : test avec l'instance source coupée
//! pendant la lecture → le flux est servi par l'autre membre.

use crate::common;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use subnet::app::AppState;
use subnet::registry::manifest::CredentialRef;
use subnet::registry::status::MemberStatus;

use common::{alice_auth, build_state, http_no_redirect, spawn_hub};

const ENV_M1: &str = "SUBNET_E4_TEST_M1_PASSWORD";
const ENV_M2: &str = "SUBNET_E4_TEST_M2_PASSWORD";

/// Deux stubs Subsonic purs (m1, m2 — relay, seul transport accepté en v1),
/// même catalogue en dur (mêmes MBID → mêmes groupes de réconciliation),
/// index rempli, santé rafraîchie, facade lancée.
async fn hub_two_stubs(tag: &str) -> (String, AppState, Vec<Arc<subnet_stub::StubState>>) {
    let (url_m1, stub_m1) = common::spawn_stub(false).await;
    let (url_m2, stub_m2) = common::spawn_stub(false).await;
    std::env::set_var(ENV_M1, common::STUB_PASSWORD);
    std::env::set_var(ENV_M2, common::STUB_PASSWORD);
    let members = vec![
        common::manifest_member(
            "m1",
            &url_m1,
            CredentialRef::Password {
                env: ENV_M1.to_string(),
            },
        ),
        common::manifest_member(
            "m2",
            &url_m2,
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
    (hub, state, vec![stub_m1, stub_m2])
}

/// Nombre d'appels `stream?id=<local>` reçus par un stub.
fn stream_calls(stub: &subnet_stub::StubState, local: &str) -> usize {
    stub.received()
        .iter()
        .filter(|(ep, p)| ep == "stream" && p.get("id").map(String::as_str) == Some(local))
        .count()
}

/// `stream?id=<id composé>` sur le hub → (status, body).
async fn stream_so1(hub: &str, id: &str) -> (u16, Vec<u8>) {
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
    (status, resp.bytes().await.unwrap().to_vec())
}

/// Les deux membres ont indexé `so-1` (même MBID → même groupe de
/// réconciliation) : deux occurrences requêtables.
#[tokio::test]
async fn doublon_indexe_sur_les_deux_membres() {
    let (_hub, state, _stubs) = hub_two_stubs("e4a").await;
    let occ = state
        .query
        .occurrences_of(&"m1.so-1".parse().unwrap(), subnet::index::EntryKind::Track)
        .await
        .expect("so-1 connu de l'index");
    assert_eq!(occ.len(), 2, "so-1 présent sur m1 et m2");
    let mut members: Vec<&str> = occ.iter().map(|e| e.member.0.as_str()).collect();
    members.sort_unstable();
    assert_eq!(members, vec!["m1", "m2"]);
}

/// Tant que les deux membres sont up, l'occurrence représentative (ordre du
/// manifeste : m1) sert le flux, quel que soit le membre de l'id demandé
/// (vérifié sur les requêtes reçues par les stubs).
#[tokio::test]
async fn source_representative_quand_tous_disponibles() {
    let (hub, _state, stubs) = hub_two_stubs("e4b").await;
    for id in ["m1.so-1", "m2.so-1"] {
        let (status, body) = stream_so1(&hub, id).await;
        assert_eq!(status, 200, "relais (v1) : 200, id={id}");
        assert_eq!(&body[..], b"SUBSONIC-STUB-AUDIO-so-1");
    }
    assert!(
        stream_calls(&stubs[0], "so-1") >= 2,
        "occurrence représentative = m1 (ordre du manifeste)"
    );
    assert_eq!(
        stream_calls(&stubs[1], "so-1"),
        0,
        "m2 n'a servi aucun flux tant que m1 est up"
    );
}

/// **Critère E4** : instance source coupée (`m1` down) + doublon sur `m2`
/// → le flux bascule sur l'alternative : servi par `m2`, sans aucun appel
/// à `m1` après la coupure.
#[tokio::test]
async fn bascule_sur_alternative_quand_source_coupee() {
    let (hub, state, stubs) = hub_two_stubs("e4c").await;

    // Source encore up : servi par m1.
    let (status, body) = stream_so1(&hub, "m1.so-1").await;
    assert_eq!(status, 200);
    assert_eq!(&body[..], b"SUBSONIC-STUB-AUDIO-so-1");
    assert_eq!(stream_calls(&stubs[0], "so-1"), 1);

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
    let (status, body) = stream_so1(&hub, "m1.so-1").await;
    assert_eq!(status, 200, "m2 sert le flux en relais");
    assert_eq!(&body[..], b"SUBSONIC-STUB-AUDIO-so-1", "même contenu");
    assert_eq!(
        stream_calls(&stubs[0], "so-1"),
        1,
        "aucun appel à m1 après la coupure"
    );
    assert_eq!(
        stream_calls(&stubs[1], "so-1"),
        1,
        "le flux a basculé sur m2 (vérifié sur la requête reçue par le stub m2)"
    );
}

/// Tous les membres du groupe down : repli sur le membre propriétaire de
/// l'id, et le relais est tenté quand même (issue #19) plutôt qu'un 503 —
/// la sonde peut être en panne fausse pendant que le flux passe encore.
#[tokio::test]
async fn tous_down_repli_proprietaire_et_relais_tente() {
    let (hub, state, stubs) = hub_two_stubs("e4e").await;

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

    // Repli sur m1 (propriétaire de l'id) ; le stub répond encore au flux
    // (seul ping est coupé) → 200.
    let (status, body) = stream_so1(&hub, "m1.so-1").await;
    assert_eq!(status, 200, "relais tenté malgré le statut down");
    assert_eq!(&body[..], b"SUBSONIC-STUB-AUDIO-so-1");
    assert_eq!(stream_calls(&stubs[0], "so-1"), 1);
}

/// Deux morceaux homonymes d'un même membre : le flux sert celui qui est
/// demandé, jamais l'autre.
#[tokio::test]
async fn un_homonyme_du_meme_membre_ne_remplace_pas_le_morceau_demande() {
    use subnet::domain::{LocalId, MemberId};
    use subnet::index::model::{EntryKind, IndexEntry, MatchStatus};

    let (members, stubs) =
        common::two_pure_stub_members("SUBNET_E4_HOMO_A", "SUBNET_E4_HOMO_B").await;
    let (hub, state) = common::hub_fresh(members, "e4-homonymes").await;
    for local in ["v1", "v2"] {
        let entry = IndexEntry {
            kind: EntryKind::Track,
            mbid: None,
            member: MemberId("m1".into()),
            local_id: LocalId(local.into()),
            parent_local_id: None,
            title: "Intro".into(),
            artist: "A".into(),
            album: local.into(),
            year: Some(2000),
            match_status: MatchStatus::Heuristic,
            entry_key: String::new(),
            score: None,
            media: Default::default(),
        };
        state.store.upsert(&entry, "s").await.unwrap();
    }

    let url = common::rest(&hub, "stream", "id=m1.v2");
    common::http_no_redirect().get(url).send().await.unwrap();

    let asked: Vec<String> = stubs[0]
        .received()
        .into_iter()
        .filter(|(endpoint, _)| endpoint.starts_with("stream"))
        .filter_map(|(_, params)| params.get("id").cloned())
        .collect();
    assert_eq!(asked, ["v2"]);
}
