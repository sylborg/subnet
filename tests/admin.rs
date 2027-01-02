//! Interface d'administration des bibliothèques (ADR 0009).

use crate::common;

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

async fn connect(hub: &str, name: &str, password: &str) -> reqwest::Response {
    http_no_redirect()
        .post(format!("{hub}/admin/connexion"))
        .header("Origin", hub)
        .form(&[("username", name), ("password", password)])
        .send()
        .await
        .expect("POST /admin/connexion")
}

/// Cookie de session de l'administratrice.
async fn session(hub: &str) -> String {
    let resp = connect(hub, BOSS.0, BOSS.1).await;
    let cookie = resp.headers()["set-cookie"].to_str().unwrap();
    cookie.split(';').next().unwrap().to_string()
}

async fn show(hub: &str, cookie: &str) -> String {
    let resp = http_no_redirect()
        .get(format!("{hub}/admin"))
        .header("Cookie", cookie)
        .send()
        .await
        .expect("GET /admin");
    resp.text().await.expect("corps")
}

async fn post(hub: &str, cookie: &str, fields: &[(&str, &str)]) -> (StatusCode, String) {
    let resp = http_no_redirect()
        .post(format!("{hub}/admin"))
        .header("Cookie", cookie)
        .header("Origin", hub)
        .form(fields)
        .send()
        .await
        .expect("POST /admin");
    (resp.status(), resp.text().await.expect("corps"))
}

/// Action d'une administratrice connectée.
async fn act(hub: &str, fields: &[(&str, &str)]) -> (StatusCode, String) {
    post(hub, &session(hub).await, fields).await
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
    for path in ["/admin", "/admin/polices/inter.woff2"] {
        let resp = reqwest::get(format!("{url}{path}")).await.unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{path}");
    }
    let resp = connect(&url, BOSS.0, BOSS.1).await;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn sans_session_la_mire_ne_montre_aucune_bibliotheque() {
    let (url, _, _) = hub("mire", |_| {}).await;
    let page = show(&url, "").await;
    assert!(page.contains("action=\"/admin/connexion\""), "{page}");
    assert!(!page.contains("<article"), "{page}");
}

#[tokio::test]
async fn mauvais_mot_de_passe_refuse() {
    let (url, _, _) = hub("mdp", |_| {}).await;
    let resp = connect(&url, BOSS.0, "faux").await;
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(!resp.headers().contains_key("set-cookie"));
}

#[tokio::test]
async fn la_connexion_pose_un_cookie_protege() {
    let (url, _, _) = hub("cookie", |_| {}).await;
    let resp = connect(&url, BOSS.0, BOSS.1).await;
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    let cookie = resp.headers()["set-cookie"].to_str().unwrap();
    for attribute in ["HttpOnly", "Secure", "SameSite=Strict", "Path=/admin"] {
        assert!(cookie.contains(attribute), "{cookie}");
    }
}

#[tokio::test]
async fn la_deconnexion_ferme_la_session() {
    let (url, _, _) = hub("sortie", |_| {}).await;
    let cookie = session(&url).await;
    assert!(show(&url, &cookie).await.contains("<article"));

    http_no_redirect()
        .post(format!("{url}/admin/deconnexion"))
        .header("Cookie", &cookie)
        .header("Origin", &url)
        .send()
        .await
        .unwrap();
    assert!(!show(&url, &cookie).await.contains("<article"));
}

#[tokio::test]
async fn une_action_sans_session_ne_fait_rien() {
    let (url, state, _) = hub("anonyme", |_| {}).await;
    let (status, _) = post(
        &url,
        "subnet_admin=faux",
        &[("action", "remove"), ("id", "b"), ("confirm", "b")],
    )
    .await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(count(&state, "b").await > 0);
}

#[tokio::test]
async fn action_venue_d_un_autre_site_refusee() {
    let (url, state, _) = hub("csrf", |_| {}).await;
    let resp = http_no_redirect()
        .post(format!("{url}/admin"))
        .header("Cookie", session(&url).await)
        .header("Origin", "https://ailleurs.example")
        .form(&[("action", "remove"), ("id", "b"), ("confirm", "b")])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    assert!(count(&state, "b").await > 0);
}

/// Pastille de chaque état : orange (Subsonic de base), grise (désactivée).
#[tokio::test]
async fn la_pastille_suit_l_etat_de_la_bibliotheque() {
    let (url, state, _) = hub("pastilles", |_| {}).await;
    let cookie = session(&url).await;
    let card = "<div class=\"etat ";
    let page = show(&url, &cookie).await;
    assert_eq!(
        page.matches(&format!("{card}degrade\"")).count(),
        2,
        "{page}"
    );

    post(&url, &cookie, &[("action", "disable"), ("id", "b")]).await;
    state.registry.refresh_health(&state.store).await;
    let page = show(&url, &cookie).await;
    assert_eq!(
        page.matches(&format!("{card}degrade\"")).count(),
        1,
        "{page}"
    );
    assert_eq!(
        page.matches(&format!("{card}desactive\"")).count(),
        1,
        "{page}"
    );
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
async fn chaque_bibliotheque_montre_ses_utilisateurs_rattaches() {
    std::env::set_var("SUBNET_TEST_ADMIN_ATTACHED", STUB_PASSWORD);
    let (url, _, _) = hub("affichage", |c| {
        c.users[0].home_member = Some("b".into());
        c.users[0].home_user = Some("al<ice".into());
        c.users[0].home_credential = Some(pure_credential("SUBNET_TEST_ADMIN_ATTACHED"));
    })
    .await;

    let page = show(&url, &session(&url).await).await;

    let cards: Vec<&str> = page.split("<article").skip(1).collect();
    let card = |id: &str| {
        let title = format!("<h2>{id}</h2>");
        *cards.iter().find(|c| c.contains(&title)).expect("carte")
    };
    assert!(!card("a").contains("rattach"), "{}", card("a"));
    assert!(
        card("b").starts_with(" class=\"rattachee\""),
        "{}",
        card("b")
    );
    assert!(
        card("b").contains("Bibliothèque de rattachement de alice (compte al&lt;ice)"),
        "{}",
        card("b")
    );
    assert!(!page.contains(STUB_PASSWORD), "le credential ne sort pas");
}

#[tokio::test]
async fn l_en_tete_renvoie_a_la_mediatheque_si_son_adresse_est_configuree() {
    let (url, _, _) = hub("lien", |c| {
        c.mediatheque_url = Some("https://media.example.tld".into());
    })
    .await;

    let page = show(&url, &session(&url).await).await;

    assert!(
        page.contains("<a href=\"https://media.example.tld\""),
        "{page}"
    );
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

#[tokio::test]
async fn la_barre_oblique_finale_mene_a_la_page() {
    let (hub, ..) = hub("slash", |_| ()).await;
    let resp = http_no_redirect()
        .get(format!("{hub}/admin/"))
        .send()
        .await
        .expect("GET /admin/");
    assert_eq!(resp.status(), StatusCode::SEE_OTHER);
    assert_eq!(resp.headers()["location"], "/admin");
}

/// Le nombre d'entrées vient du dernier scan : recompter l'index prenait plus
/// de dix secondes sur un disque dur.
#[tokio::test]
async fn les_entrees_affichees_viennent_du_dernier_scan() {
    let (url, state, _) = hub("entrees", |_| {}).await;
    let cookie = session(&url).await;
    assert_eq!(
        show(&url, &cookie)
            .await
            .matches("9 entrées indexées")
            .count(),
        2
    );

    let a = MemberId("a".into());
    state.store.start_scan(&a, "s2").await.unwrap();
    state
        .store
        .update_scan_checkpoint(&a, "s2", 500, 42)
        .await
        .unwrap();
    let html = show(&url, &cookie).await;
    assert!(html.contains("Scan en cours : 42 entrées lues"), "{html}");

    state.store.mark_scan_failed(&a, "s2").await.unwrap();
    let html = show(&url, &cookie).await;
    assert!(
        html.contains("Dernier scan en échec après 42 entrées lues"),
        "{html}"
    );

    state.store.delete_member(&a).await.unwrap();
    let html = show(&url, &cookie).await;
    assert!(html.contains("Pas encore scannée"), "{html}");
}
