//! Tests dédiés de l'issue #8 (B4) — Adhésion via `POST /notify`.
//!
//! Couvre les critères d'acceptation :
//! - **endpoint authentifié** : `POST /notify?member=<id>&token=<token>`
//!   vérifie le token déclaré dans le manifeste (résolu depuis l'env,
//!   comparaison en temps constant) — 400 sans token, 401 si membre inconnu
//!   ou token invalide, et aucun rescan dans ces cas ;
//! - **idempotent** : plusieurs appels valides → même réponse 200, même
//!   effet (rescan refait proprement, index sans doublons) ;
//! - **ré-index ciblé au membre notifié** : seul le membre notifié est
//!   rescanné, les autres membres ne reçoivent aucun appel.

mod common;

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use subnet::app::AppState;
use subnet::domain::MemberId;
use subnet::registry::manifest::{CredentialRef, ManifestMember, NotifyRef};
use subnet::subsonic_stub::StubState;

use common::{build_state, pure_credential, spawn_hub, spawn_stub};

const ENV_NOTIFY_A: &str = "SUBNET_B4_TEST_NOTIFY_A";
const ENV_NOTIFY_B: &str = "SUBNET_B4_TEST_NOTIFY_B";
const TOKEN_A: &str = "tok-a-0123456789abcdef0123456789abcdef";
const TOKEN_B: &str = "tok-b-0123456789abcdef0123456789abcdef";

/// Membre de test avec token `POST /notify` (résolu depuis `notify_env`).
fn member_notify(
    id: &str,
    url: &str,
    credential: CredentialRef,
    notify_env: &str,
    token: &str,
) -> ManifestMember {
    std::env::set_var(notify_env, token);
    let mut m = common::manifest_member(id, url, credential);
    m.notify = Some(NotifyRef {
        env: notify_env.to_string(),
    });
    m
}

/// Deux membres (stubs Subsonic purs) avec tokens notify, Hub construit,
/// santé + index initial remplis. Retourne (stub_a, stub_b, state, hub_url).
async fn hub_two_members() -> (Arc<StubState>, Arc<StubState>, AppState, String) {
    let (url_a, stub_a) = spawn_stub(false).await;
    let (url_b, stub_b) = spawn_stub(false).await;
    let members = vec![
        member_notify(
            "a",
            &url_a,
            pure_credential("SUBNET_B4_TEST_PUR_A"),
            ENV_NOTIFY_A,
            TOKEN_A,
        ),
        member_notify(
            "b",
            &url_b,
            pure_credential("SUBNET_B4_TEST_PUR_B"),
            ENV_NOTIFY_B,
            TOKEN_B,
        ),
    ];
    let state = build_state(common::config_with_members(members, "b4", 30)).await;
    state.registry.refresh_health(&state.store).await;
    state.scan_now().await.expect("scan initial");
    let hub = spawn_hub(state.clone()).await;
    (stub_a, stub_b, state, hub)
}

/// Attend qu'une condition devienne vraie (poll 100 ms, timeout 5 s).
async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..50 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timeout en attendant : {what}");
}

async fn post_notify(hub: &str, query: &str) -> (u16, Value) {
    let http = reqwest::Client::new();
    let resp = http
        .post(format!("{hub}/notify?{query}"))
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let body = resp.json().await.unwrap();
    (status, body)
}

/// Critère « ré-index ciblé au membre notifié » + authentifié :
/// `POST /notify?member=a&token=…` valide → 200, seul le membre `a` est
/// rescanné (le membre `b` ne reçoit aucun appel), l'index reste cohérent.
#[tokio::test]
async fn notify_authentifie_declenche_rescan_cible_uniquement() {
    let (stub_a, stub_b, state, hub) = hub_two_members().await;
    assert_eq!(
        state.store.count().await.unwrap(),
        18,
        "index initial: 9+9 (morceaux+albums+artistes)"
    );

    let before_a = stub_a.called_endpoints().len();
    let before_b = stub_b.called_endpoints().len();

    let (status, body) = post_notify(&hub, &format!("member=a&token={TOKEN_A}")).await;
    assert_eq!(status, 200, "notify authentifié → 200");
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(body["subsonic-response"]["notified"], "a");

    // Le rescan ciblé de 'a' démarre (getAlbumList2 chez le stub a).
    let a = stub_a.clone();
    let before = before_a;
    wait_for("rescan ciblé de a", move || {
        a.called_endpoints()[before..]
            .iter()
            .any(|e| e == "getAlbumList2")
    })
    .await;

    // Le membre 'b' n'a reçu **aucun** appel : ré-index bien ciblé.
    assert_eq!(
        stub_b.called_endpoints().len(),
        before_b,
        "membre non notifié : aucun appel"
    );

    // Index toujours cohérent après rescan (pas de doublons, PK member+local_id).
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        state.store.count().await.unwrap(),
        18,
        "pas de doublons après rescan"
    );
    let ca = state
        .store
        .count_by_status(&MemberId("a".into()), subnet::index::MatchStatus::Heuristic)
        .await
        .unwrap();
    let exact = state
        .store
        .count_by_status(&MemberId("a".into()), subnet::index::MatchStatus::ExactMbid)
        .await
        .unwrap();
    assert_eq!(
        (ca, exact),
        (6, 3),
        "membre a ré-indexé (9 entrées : 6 heuristique + 3 MBID — morceaux, album al-1, artiste ar-1)"
    );
}

/// Critère « endpoint authentifié » : sans token → 400 ; token invalide ou
/// membre inconnu → 401 ; et dans tous ces cas **aucun rescan** n'est déclenché.
#[tokio::test]
async fn notify_refuse_sans_auth_et_ne_declenche_rien() {
    let (stub_a, _stub_b, _state, hub) = hub_two_members().await;
    let before = stub_a.called_endpoints().len();

    // Sans token → 400 (paramètre requis).
    let (status, body) = post_notify(&hub, "member=a").await;
    assert_eq!(status, 400);
    assert_eq!(body["subsonic-response"]["status"], "failed");

    // Token invalide → 401 (code Subsonic 40).
    let (status, body) = post_notify(&hub, "member=a&token=mauvais-token").await;
    assert_eq!(status, 401);
    assert_eq!(body["subsonic-response"]["error"]["code"], 40);

    // Membre inconnu → 401 (même avec un token valide d'un autre membre).
    let (status, _) = post_notify(&hub, &format!("member=inconnu&token={TOKEN_A}")).await;
    assert_eq!(status, 401);

    // Membre sans token déclaré → 401 (ici tous les membres en ont un, donc
    // un membre déclaré sans notify n'accepterait aucun token).
    // Aucun rescan dans tous les cas :
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        stub_a.called_endpoints().len(),
        before,
        "notify refusé → aucun appel au membre"
    );
}

/// Critère « idempotent » : deux appels valides → deux 200 identiques, deux
/// rescans du même membre, index toujours sans doublons.
#[tokio::test]
async fn notify_est_idempotent() {
    let (stub_a, _stub_b, state, hub) = hub_two_members().await;

    let (s1, b1) = post_notify(&hub, &format!("member=a&token={TOKEN_A}")).await;
    let (s2, b2) = post_notify(&hub, &format!("member=a&token={TOKEN_A}")).await;
    assert_eq!(
        (s1, s2),
        (200, 200),
        "deux appels valides → 200 tous les deux"
    );
    assert_eq!(b1, b2, "réponse identique (idempotent)");

    // Deux rescans du membre 'a' (getAlbumList2 appelé au moins 2 fois de plus).
    let a = stub_a.clone();
    wait_for("deux rescans de a", move || {
        a.called_endpoints()
            .iter()
            .filter(|e| *e == "getAlbumList2")
            .count()
            >= 3 // 1 scan initial + 2 rescans
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        state.store.count().await.unwrap(),
        18,
        "idempotent : index stable, pas de doublons"
    );
}

/// Membre `down` notifié : le notify est acquitté (200, idempotent) mais le
/// rescan est sauté (aucun appel au membre down).
#[tokio::test]
async fn notify_membre_down_acquitte_sans_scan() {
    let (stub_a, _stub_b, state, hub) = hub_two_members().await;

    stub_a
        .fail_ping
        .store(true, std::sync::atomic::Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let before = stub_a.called_endpoints().len();

    let (status, body) = post_notify(&hub, &format!("member=a&token={TOKEN_A}")).await;
    assert_eq!(
        status, 200,
        "acquitté même si down (idempotent, sans erreur)"
    );
    assert_eq!(body["subsonic-response"]["status"], "ok");

    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        stub_a.called_endpoints().len(),
        before,
        "membre down : aucun appel de rescan ne lui est adressé"
    );
}
