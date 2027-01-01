//! Tests de l'issue #76 (E5) — **bibliothèque de rattachement et credential
//! délégué par utilisateur** (modèle tranché par #75).
//!
//! Chaque utilisateur Hub déclare sa bibliothèque de rattachement
//! (`home_member`, un membre du manifeste vérifié) et un credential délégué
//! de **son** compte sur ce membre, résolu depuis l'environnement (comme les
//! comptes de service, issue #5). `account_for(user, home)` renvoie ce
//! compte délégué ; les autres membres restent servis par le compte de
//! service. Le credential délégué n'apparaît jamais dans les logs, les URL
//! remises au client ni les réponses ; le credential envoyé par le client au
//! Hub n'est jamais transmis au membre.

use crate::common;

use subnet::app::AppState;
use subnet::config::{Config, UserConfig};
use subnet::domain::MemberId;
use subnet::identity::HubUser;
use subnet::registry::manifest::CredentialRef;

use common::{build_state, get_json, http_no_redirect, spawn_hub, STUB_PASSWORD};

const ENV_SVC_NAS: &str = "SUBNET_E5_SVC_NAS_KEY";
const ENV_SVC_M2: &str = "SUBNET_E5_SVC_M2_KEY";
const ENV_ALICE_NAS: &str = "SUBNET_E5_ALICE_NAS_DELEGUE";
/// apiKey **facade** d'alice (ce que le client envoie au Hub).
const ALICE_FACADE_KEY: &str = "alice-facade-key";
/// Secret délégué d'alice sur sa bibliothèque `nas` (jamais en clair).
const ALICE_DELEGUE: &str = "SECRET-DELEGUE-ALICE-NAS";

/// Construit la config complète avec les deux stubs donnés ; alice a pour
/// bibliothèque de rattachement `home_member` (ou aucune) avec un credential
/// délégué résolu depuis l'env.
fn config_with_urls(url_nas: &str, url_m2: &str, home_member: Option<&str>) -> Config {
    std::env::set_var(ENV_SVC_NAS, STUB_PASSWORD);
    std::env::set_var(ENV_SVC_M2, STUB_PASSWORD);
    std::env::set_var(ENV_ALICE_NAS, ALICE_DELEGUE);
    let mut cfg = common::config_with_members(
        vec![
            common::manifest_member(
                "nas",
                url_nas,
                CredentialRef::ApiKey {
                    env: ENV_SVC_NAS.to_string(),
                },
            ),
            common::manifest_member(
                "m2",
                url_m2,
                CredentialRef::ApiKey {
                    env: ENV_SVC_M2.to_string(),
                },
            ),
        ],
        "e5",
        30,
    );
    cfg.users = vec![UserConfig {
        name: "alice".to_string(),
        password: None,
        api_key: Some(ALICE_FACADE_KEY.to_string()),
        home_member: home_member.map(str::to_string),
        home_user: None,
        home_credential: Some(CredentialRef::ApiKey {
            env: ENV_ALICE_NAS.to_string(),
        }),
        admin: false,
    }];
    cfg
}

/// Critères : config utilisateur (home_member + credential délégué résolu
/// depuis l'env) et `account_for(user, home)` renvoie le compte délégué ;
/// les autres membres restent servis par le compte de service.
#[tokio::test]
async fn account_for_home_renvoie_le_compte_delegue() {
    let (url_nas, _s1) = common::spawn_stub(true).await;
    let (url_m2, _s2) = common::spawn_stub(true).await;
    let state = build_state(config_with_urls(&url_nas, &url_m2, Some("nas"))).await;

    let alice = HubUser("alice".into());
    let accounts = state.accounts();
    let home = accounts
        .identity
        .account_for(&alice, &MemberId("nas".into()))
        .expect("compte délégué sur la bibliothèque de rattachement");
    assert_eq!(home.api_key.as_deref(), Some(ALICE_DELEGUE));
    assert_eq!(home.user, "alice", "home_user défaut = name");
    assert_eq!(home.member, MemberId("nas".into()));

    // Autre membre → compte de service (mapping par défaut "*").
    let other = accounts
        .identity
        .account_for(&alice, &MemberId("m2".into()))
        .expect("compte de service sur m2");
    assert_eq!(other.user, "subnet");
    assert_eq!(other.api_key.as_deref(), Some(STUB_PASSWORD));
}

/// Critère : rejet au chargement si le membre de rattachement est **absent du
/// manifeste vérifié** (pas ignoré en silence), sans fuiter de secret.
#[tokio::test]
async fn home_absent_du_manifeste_rejete_au_chargement() {
    let (url_nas, _s1) = common::spawn_stub(true).await;
    let (url_m2, _s2) = common::spawn_stub(true).await;
    let cfg = config_with_urls(&url_nas, &url_m2, Some("ghost"));
    let err = match AppState::build(cfg).await {
        Err(e) => e,
        Ok(_) => panic!("home_member 'ghost' absent du manifeste → rejet attendu"),
    };
    let msg = err.to_string();
    assert!(msg.contains("ghost") && msg.contains("manifeste"), "{msg}");
    assert!(
        !msg.contains(ALICE_DELEGUE),
        "pas de secret dans l'erreur : {msg}"
    );
}

/// Critères de non-fuite, de bout en bout via la facade :
/// - le credential envoyé par le client au Hub (apiKey facade d'alice) n'est
///   **jamais transmis au membre** (vérifié sur la requête reçue par le stub) ;
/// - le credential délégué n'apparaît **ni dans les requêtes au membre, ni
///   dans la réponse au client**.
#[tokio::test]
async fn aucun_credential_utilisateur_ni_delegue_ne_fuit_vers_le_membre() {
    let (url_nas, stub_nas) = common::spawn_stub(true).await;
    let (url_m2, stub_m2) = common::spawn_stub(true).await;
    let state = build_state(config_with_urls(&url_nas, &url_m2, Some("nas"))).await;
    state.registry.refresh_health(&state.store).await;
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();

    // Requête facade authentifiée par l'apiKey **facade** d'alice ; getLyrics
    // est un endpoint noyau qui fanoute vers un membre sain.
    let body = get_json(
        &http,
        &format!(
            "{hub}/rest/getLyrics.view?artist=Artiste%20A&title=Love%20Song&v=1.16.1&c=test&f=json&apiKey={ALICE_FACADE_KEY}"
        ),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let text = serde_json::to_string(&body).unwrap();
    assert!(
        !text.contains(ALICE_DELEGUE),
        "le credential délégué fuit dans la réponse : {text}"
    );

    // La requête reçue par le membre utilise le compte de service, jamais le
    // credential du client ni le credential délégué. Les deux membres sont
    // sains : le premier interrogé n'est pas fixé, on inspecte les deux.
    let received: Vec<_> = stub_nas
        .received()
        .into_iter()
        .chain(stub_m2.received())
        .collect();
    let lyrics_call = received
        .iter()
        .find(|(ep, _)| ep == "getLyrics")
        .expect("getLyrics appelé sur un membre");
    let params = &lyrics_call.1;
    assert_eq!(
        params.get("apiKey").map(String::as_str),
        Some(STUB_PASSWORD),
        "auth du compte de service vers le membre : {params:?}"
    );
    assert!(
        !params.contains_key("t") && !params.contains_key("p"),
        "aucun token/mot de passe client transmis : {params:?}"
    );
    for (_ep, p) in &received {
        assert!(
            !p.values()
                .any(|v| v == ALICE_FACADE_KEY || v == ALICE_DELEGUE),
            "credential utilisateur/délégué transmis au membre : {p:?}"
        );
    }
}
