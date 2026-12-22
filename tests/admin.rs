//! Interface d'administration des bibliothèques (ADR 0009).

mod common;

use common::*;
use reqwest::StatusCode;
use subnet::app::AppState;
use subnet::config::Config;
use subnet::domain::MemberId;

const BOSS: (&str, &str) = ("alice", ALICE_PASS);

/// Hub à deux membres scannés, `alice` administratrice.
async fn hub(tag: &str, tune: impl FnOnce(&mut Config)) -> (String, AppState, Config) {
    let (a, _) = spawn_stub(false).await;
    let (b, _) = spawn_stub(false).await;
    let env = format!("SUBNET_TEST_ADMIN_{}", tag.to_ascii_uppercase());
    std::env::set_var(&env, STUB_PASSWORD);
    let mut cfg = config_with_members(
        vec![
            manifest_member("a", &a, pure_credential(&env)),
            manifest_member("b", &b, pure_credential(&env)),
        ],
        tag,
        3600,
    );
    cfg.users[0].admin = true;
    tune(&mut cfg);
    let (url, state) = hub_from_config(cfg.clone()).await;
    state.registry.refresh_health(&state.store).await;
    state.scan_now().await.expect("scan");
    (url, state, cfg)
}

async fn act(hub: &str, fields: &[(&str, &str)]) -> (StatusCode, String) {
    let resp = http_no_redirect()
        .post(format!("{hub}/admin"))
        .basic_auth(BOSS.0, Some(BOSS.1))
        .header("Origin", hub)
        .form(fields)
        .send()
        .await
        .expect("POST /admin");
    (resp.status(), resp.text().await.expect("corps"))
}

/// Membres cités par une recherche qui ramène tout.
async fn members_in_search(hub: &str) -> Vec<String> {
    let url = rest(hub, "search3", "query=&songCount=500");
    let body = get_json(&reqwest::Client::new(), &url).await;
    let mut ids: Vec<String> = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| s["id"].as_str().unwrap().split('.').next().unwrap().into())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

async fn count(state: &AppState, member: &str) -> i64 {
    state
        .store
        .count_member(&MemberId(member.into()))
        .await
        .expect("compte")
}

#[tokio::test]
async fn sans_administrateur_la_page_n_existe_pas() {
    let (url, _, _) = hub("sans_admin", |c| c.users[0].admin = false).await;
    let resp = reqwest::Client::new()
        .get(format!("{url}/admin"))
        .basic_auth(BOSS.0, Some(BOSS.1))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn mauvais_mot_de_passe_refuse() {
    let (url, _, _) = hub("mdp", |_| {}).await;
    let resp = reqwest::Client::new()
        .get(format!("{url}/admin"))
        .basic_auth(BOSS.0, Some("faux"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(resp.headers().contains_key("www-authenticate"));
}

#[tokio::test]
async fn action_venue_d_un_autre_site_refusee() {
    let (url, state, _) = hub("csrf", |_| {}).await;
    let resp = reqwest::Client::new()
        .post(format!("{url}/admin"))
        .basic_auth(BOSS.0, Some(BOSS.1))
        .header("Origin", "https://ailleurs.example")
        .form(&[("action", "remove"), ("id", "b"), ("confirm", "b")])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(count(&state, "b").await > 0);
}

#[tokio::test]
async fn desactiver_masque_en_gardant_l_index_puis_reactiver_rend_tout() {
    let (url, state, _) = hub("bascule", |_| {}).await;
    let before = count(&state, "b").await;

    let (status, _) = act(&url, &[("action", "disable"), ("id", "b")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    state.registry.refresh_health(&state.store).await;
    assert_eq!(members_in_search(&url).await, ["a"]);
    assert_eq!(count(&state, "b").await, before);
    let stream = rest(&url, "stream", "id=b.so-1");
    let resp = reqwest::get(stream).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    act(&url, &[("action", "enable"), ("id", "b")]).await;
    state.registry.refresh_health(&state.store).await;
    assert!(state
        .registry
        .get(&MemberId("b".into()))
        .await
        .unwrap()
        .is_available());
    assert_eq!(count(&state, "b").await, before);
    assert!(state.store.disabled_members().await.unwrap().is_empty());
}

#[tokio::test]
async fn la_desactivation_survit_au_redemarrage() {
    let (url, _, cfg) = hub("redemarrage", |_| {}).await;
    act(&url, &[("action", "disable"), ("id", "b")]).await;

    let (url, _) = hub_from_config(cfg).await;
    assert_eq!(members_in_search(&url).await, ["a"]);
}

#[tokio::test]
async fn supprimer_exige_de_retaper_l_identifiant() {
    let (url, state, _) = hub("confirm", |_| {}).await;
    let (status, body) = act(&url, &[("action", "remove"), ("id", "b"), ("confirm", "a")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("non confirmée"), "{body}");
    assert!(count(&state, "b").await > 0);
}

#[tokio::test]
async fn supprimer_retire_du_manifeste_et_purge_l_index() {
    let (url, state, cfg) = hub("suppression", |_| {}).await;
    let (status, _) = act(&url, &[("action", "remove"), ("id", "b"), ("confirm", "b")]).await;

    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(count(&state, "b").await, 0);
    assert!(state.registry.get(&MemberId("b".into())).await.is_none());
    let manifest = std::fs::read_to_string(&cfg.manifest_path).unwrap();
    assert!(!manifest.contains("\"b\""), "{manifest}");
    let (url, _) = hub_from_config(cfg).await;
    assert_eq!(members_in_search(&url).await, ["a"]);
}

#[tokio::test]
async fn la_derniere_bibliotheque_active_est_protegee() {
    let (url, state, _) = hub("derniere", |_| {}).await;
    act(&url, &[("action", "disable"), ("id", "b")]).await;

    let (status, body) = act(&url, &[("action", "disable"), ("id", "a")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(body.contains("dernière bibliothèque active"), "{body}");
    let (status, _) = act(&url, &[("action", "remove"), ("id", "a"), ("confirm", "a")]).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(count(&state, "a").await > 0);
}

#[tokio::test]
async fn la_bibliotheque_de_rattachement_est_protegee() {
    std::env::set_var("SUBNET_TEST_ADMIN_HOME", STUB_PASSWORD);
    let (url, state, _) = hub("rattachement", |c| {
        c.users[0].home_member = Some("b".into());
        c.users[0].home_credential = Some(pure_credential("SUBNET_TEST_ADMIN_HOME"));
    })
    .await;

    for fields in [
        &[("action", "disable"), ("id", "b")][..],
        &[("action", "remove"), ("id", "b"), ("confirm", "b")][..],
    ] {
        let (status, body) = act(&url, fields).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body.contains("rattachement"), "{body}");
    }
    assert!(count(&state, "b").await > 0);
}
