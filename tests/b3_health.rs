//! Tests dédiés de l'issue #7 (B3) — Santé continue des membres.
//!
//! Couvre les critères d'acceptation :
//! - **statut par membre (up/down/degraded) consultable** : en mémoire
//!   (`Registry::members()`) et persisté en base (`member_profiles`, statut
//!   déduit), affichable via `subnet members` (`format_member_profiles`) ;
//! - **ping périodique** : boucle de sondage dédiée (`spawn_health_checks`,
//!   `health_check_interval_secs`) qui bascule le statut sans intervention ;
//! - **bascule immédiate sans erreur côté client** : dès le `ping` KO d'un
//!   membre, les requêtes suivantes l'esquivent (les autres membres répondent,
//!   aucun appel ne lui est adressé) ; si tous les membres sont `down`,
//!   réponse 503 propre. Le browse (`getAlbum`), servi depuis l'index
//!   (issue #14 / D2), continue de répondre depuis le cache sur l'occurrence
//!   représentative restante.

use crate::common;

use std::sync::atomic::Ordering;

use serde_json::json;

use subnet::app::AppState;
use subnet::config::Config;
use subnet::domain::MemberId;
use subnet::registry::profile::format_member_profiles;
use subnet::registry::status::MemberStatus;

use common::{
    auth_q, get_json_status, open_credential, pure_credential, spawn_hub, spawn_stub, ALICE_PASS,
};

/// Variables d'environnement des credentials de membre de test (issue #5).
const ENV_OPEN_API_KEY: &str = "SUBNET_B3_TEST_OPEN_API_KEY";
const ENV_PUR_PASSWORD: &str = "SUBNET_B3_TEST_PUR_PASSWORD";

/// Config de test b3 (tag de base dédié, intervalle de sonde paramétrable).
fn cfg(manifest_path: String, tag: &str, health_check_interval_secs: u64) -> Config {
    common::test_config(
        manifest_path,
        &format!("b3-{tag}"),
        health_check_interval_secs,
    )
}

// --- Critère 1 : statut up/down/degraded consultable ---

/// Trois membres : OpenSubsonic (up), Subsonic pur (degraded), ping KO (down).
/// Statut consultable en mémoire et persisté en base.
#[tokio::test]
async fn statuts_trois_etats_consultables_en_memoire_et_en_base() {
    let (open_url, _s1) = spawn_stub(true).await;
    let (pur_url, _s2) = spawn_stub(false).await;
    let (down_url, down_stub) = spawn_stub(true).await;
    down_stub.fail_ping.store(true, Ordering::SeqCst);

    let manifest = common::write_signed_manifest(vec![
        common::manifest_member("open", &open_url, open_credential(ENV_OPEN_API_KEY)),
        common::manifest_member("pur", &pur_url, pure_credential(ENV_PUR_PASSWORD)),
        common::manifest_member("down", &down_url, open_credential(ENV_OPEN_API_KEY)),
    ]);
    let state = AppState::build(cfg(manifest, "statuts", 30))
        .await
        .expect("build");
    state.registry.refresh_health(&state.store).await;

    // En mémoire : les 3 états.
    let members = state.registry.members().await;
    let status_of = |id: &str| {
        members
            .iter()
            .find(|m| m.id == MemberId(id.into()))
            .unwrap()
            .status
    };
    assert_eq!(
        status_of("open"),
        MemberStatus::Up,
        "ping OK + annonces → up"
    );
    assert_eq!(
        status_of("pur"),
        MemberStatus::Degraded,
        "ping OK sans annonce → degraded"
    );
    assert_eq!(status_of("down"), MemberStatus::Down, "ping KO → down");
    // Disponibilité : up + degraded disponibles, down esquivé.
    let avail = state.registry.available_members().await;
    assert_eq!(avail.len(), 2);
    assert!(avail.iter().all(|m| m.id != MemberId("down".into())));

    // Persisté en base : profil consultable, statut déduit (up/down/degraded).
    for (id, expected) in [
        ("open", MemberStatus::Up),
        ("pur", MemberStatus::Degraded),
        ("down", MemberStatus::Down),
    ] {
        let p = state
            .store
            .member_profile(&MemberId(id.into()))
            .await
            .unwrap()
            .expect("profil persisté");
        assert_eq!(p.status(), expected, "profil {id}");
    }

    // Affichable (`subnet members` → format_member_profiles).
    let profiles = state.store.member_profiles().await.unwrap();
    let txt = format_member_profiles(&profiles);
    assert!(txt.contains("statut: up"), "{txt}");
    assert!(txt.contains("statut: degraded"), "{txt}");
    assert!(txt.contains("statut: down"), "{txt}");
}

// --- Critère 2 : bascule immédiate sans erreur côté client ---

/// Un membre tombe (`ping` KO) : dès le refresh suivant, les requêtes de la
/// facade l'esquivent — aucun appel ne lui est adressé, l'autre membre
/// répond 200 sans erreur côté client ; une requête ciblée sur le membre down
/// reçoit une réponse propre depuis l'index. Tous down → search3 répond
/// encore `ok` depuis le cache (groupes all-down sautés).
#[tokio::test]
async fn bascule_down_immediate_et_requetes_esquivent_sans_erreur() {
    let (open_url, open_stub) = spawn_stub(true).await;
    let (pur_url, pur_stub) = spawn_stub(false).await;

    let manifest = common::write_signed_manifest(vec![
        common::manifest_member("open", &open_url, open_credential(ENV_OPEN_API_KEY)),
        common::manifest_member("pur", &pur_url, pure_credential(ENV_PUR_PASSWORD)),
    ]);
    let state = AppState::build(cfg(manifest, "bascule", 30))
        .await
        .expect("build");
    state.registry.refresh_health(&state.store).await;
    state.scan_now().await.unwrap(); // index rempli (browse servi depuis l'index, #14)
    let hub = spawn_hub(state.clone()).await;
    let http = reqwest::Client::new();
    let auth = auth_q("alice", ALICE_PASS);

    // Avant la panne : les deux membres répondent à search3.
    let (status, body) = get_json_status(
        &http,
        &format!("{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["subsonic-response"]["status"], "ok");

    // Panne du membre 'open' + sonde : bascule immédiate.
    open_stub.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    assert_eq!(
        state
            .registry
            .get(&MemberId("open".into()))
            .await
            .unwrap()
            .status,
        MemberStatus::Down
    );

    // Requête suivante : 200, servie par 'pur' — aucune erreur côté client.
    let before_down_calls = open_stub.called_endpoints().len();
    let (status, body) = get_json_status(
        &http,
        &format!("{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(status, 200, "bascule immédiate : l'autre membre répond");
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap();
    assert!(
        songs
            .iter()
            .all(|s| s["id"].as_str().unwrap().starts_with("pur.")),
        "seul le membre disponible a répondu: {songs:?}"
    );
    // Aucun appel adressé au membre down par la requête.
    assert_eq!(
        open_stub.called_endpoints().len(),
        before_down_calls,
        "membre down esquivé : aucun appel ne lui est adressé"
    );

    // Requête ciblée sur le membre down (id composé) : le browse est servi
    // depuis l'index (issue #14 / D2) — l'occurrence représentative bascule sur
    // l'autre membre (pur), aucun appel n'est adressé à 'open'.
    let before = open_stub.called_endpoints().len();
    let (status, body) = get_json_status(
        &http,
        &format!("{hub}/rest/getAlbum.view?id=open.al-1&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(
        status, 200,
        "getAlbum servi depuis l'index malgré le membre down (cache, invariant §5)"
    );
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["album"]["id"], "pur.al-1",
        "occurrence représentative basculée sur le membre sain"
    );
    assert_eq!(
        open_stub.called_endpoints().len(),
        before,
        "membre down esquivé : aucun appel ne lui est adressé"
    );

    // Tous les membres down : search3 est servi depuis l'index (issue #15 /
    // D3) → 200 `ok`, les groupes all-down sont sautés, aucun appel réseau.
    pur_stub.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let calls_open = open_stub.called_endpoints().len();
    let calls_pur = pur_stub.called_endpoints().len();
    let (status, body) = get_json_status(
        &http,
        &format!("{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(status, 200, "search3 répond depuis l'index même tous down");
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["searchResult3"]["song"],
        serde_json::json!([]),
        "groupes all-down sautés (filtre dur)"
    );
    assert_eq!(open_stub.called_endpoints().len(), calls_open);
    assert_eq!(pur_stub.called_endpoints().len(), calls_pur);

    // Retour à la normale : 'open' redevient up, les requêtes repartent.
    open_stub.fail_ping.store(false, Ordering::SeqCst);
    pur_stub.fail_ping.store(false, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    assert_eq!(
        state
            .registry
            .get(&MemberId("open".into()))
            .await
            .unwrap()
            .status,
        MemberStatus::Up
    );
    let (status, _) = get_json_status(
        &http,
        &format!("{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(status, 200);
}

/// **Ping périodique** : la boucle de sondage (`spawn_health_checks`,
/// intervalle 1 s en test) bascule le membre en `down` toute seule après la
/// panne, sans appel manuel de refresh — et le profil persisté suit.
#[tokio::test]
async fn health_check_periodique_bascule_sans_intervention() {
    let (open_url, open_stub) = spawn_stub(true).await;
    let manifest = common::write_signed_manifest(vec![common::manifest_member(
        "open",
        &open_url,
        open_credential(ENV_OPEN_API_KEY),
    )]);
    // Intervalle de sonde court (1 s) pour le test.
    let state = AppState::build(cfg(manifest, "periodique", 1))
        .await
        .expect("build");
    state.registry.refresh_health(&state.store).await;
    assert_eq!(
        state
            .registry
            .get(&MemberId("open".into()))
            .await
            .unwrap()
            .status,
        MemberStatus::Up
    );

    // Démarre la boucle de santé continue, puis panne du membre.
    state.spawn_health_checks();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    open_stub.fail_ping.store(true, Ordering::SeqCst);

    // Sans aucun refresh manuel : la sonde périodique bascule le membre
    // (attendu au tick suivant, ~1 s ; échéance large contre une CI lente).
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let m = state.registry.get(&MemberId("open".into())).await.unwrap();
        if m.status == MemberStatus::Down {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "sonde périodique → down auto, statut : {:?}",
            m.status
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    // Le profil persisté suit la bascule.
    let p = state
        .store
        .member_profile(&MemberId("open".into()))
        .await
        .unwrap()
        .expect("profil");
    assert_eq!(p.status(), MemberStatus::Down);
    assert!(p.updated_at > 0);

    // Le membre n'est plus destinataire des requêtes.
    assert!(state.registry.available_members().await.is_empty());
    let _ = json!(null); // json importé pour les tests de facade (évite warning)
}
