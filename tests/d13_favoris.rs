//! Tests de l'issue #78 (D13) — favoris et notes (`star`/`unstar`,
//! `setRating`, `getStarred2`) sur la bibliothèque de rattachement
//! (ADR 0005).
//!
//! alice est rattachée à m1, bob à m2, carol n'a pas de bibliothèque ; m2
//! porte en plus l'album `al-solo`, absent de m1 (fixture `hub_homes`).

mod common;

use serde_json::Value;

use common::{
    get_json, http_no_redirect, hub_homes, user_calls_to, values_of, HomesHub, ALICE_KEY,
    ALICE_ON_M1, BOB_KEY, CAROL_KEY,
};

/// Ids des morceaux favoris vus par l'utilisateur `key`.
async fn favoris(h: &HomesHub, key: &str) -> Vec<String> {
    let body = get_json(&http_no_redirect(), &h.url(key, "getStarred2", "")).await;
    body["subsonic-response"]["starred2"]["song"]
        .as_array()
        .unwrap_or_else(|| panic!("starred2.song attendu : {body}"))
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect()
}

async fn ok(h: &HomesHub, key: &str, endpoint: &str, query: &str) -> Value {
    let body = get_json(&http_no_redirect(), &h.url(key, endpoint, query)).await;
    assert_eq!(body["subsonic-response"]["status"], "ok", "{body}");
    body
}

/// Critère : `star` (valeurs multiples de `id`, `albumId`, `artistId`)
/// atterrit sur la bibliothèque, ids traduits via l'index, compte délégué.
#[tokio::test]
async fn star_valeurs_multiples_traduites_vers_la_bibliotheque() {
    let h = hub_homes("d13-star").await;
    ok(
        &h,
        ALICE_KEY,
        "star",
        "id=m1.so-1&id=m2.so-2&albumId=m2.al-1&artistId=m1.ar-1",
    )
    .await;
    let calls = user_calls_to(&h.m1, "star");
    assert_eq!(calls.len(), 1);
    assert_eq!(values_of(&calls[0], "id"), vec!["so-1", "so-2"]);
    assert_eq!(values_of(&calls[0], "albumId"), vec!["al-1"]);
    assert_eq!(values_of(&calls[0], "artistId"), vec!["ar-1"]);
    assert_eq!(values_of(&calls[0], "apiKey"), vec![ALICE_ON_M1]);
    assert!(user_calls_to(&h.m2, "star").is_empty());
}

/// Critère : `unstar` traduit aussi ; `getStarred2` servi par la
/// bibliothèque, ids réécrits en `home.x`.
#[tokio::test]
async fn unstar_et_get_starred2_ids_reecrits() {
    let h = hub_homes("d13-unstar").await;
    ok(&h, ALICE_KEY, "star", "id=m1.so-1&id=m1.so-2").await;
    ok(&h, ALICE_KEY, "unstar", "id=m2.so-1").await;
    assert_eq!(favoris(&h, ALICE_KEY).await, vec!["m1.so-2"]);
}

/// Critère : `setRating` (0–5) atterrit sur la bibliothèque, id traduit.
#[tokio::test]
async fn set_rating_traduit_vers_la_bibliotheque() {
    let h = hub_homes("d13-rating").await;
    ok(&h, ALICE_KEY, "setRating", "id=m2.so-1&rating=4").await;
    let calls = user_calls_to(&h.m1, "setRating");
    assert_eq!(values_of(&calls[0], "id"), vec!["so-1"]);
    assert_eq!(values_of(&calls[0], "rating"), vec!["4"]);
}

/// Critère : contenu hors bibliothèque → erreur explicite (code 70), aucun
/// appel, pas même pour les ids traduisibles de la même requête.
#[tokio::test]
async fn hors_bibliotheque_refuse_code_70_sans_appel() {
    let h = hub_homes("d13-hors").await;
    common::assert_refus_hors_bibliotheque(&h, "star", "id=m1.so-1&id=m2.so-al-solo-0").await;
    common::assert_refus_hors_bibliotheque(&h, "setRating", "id=m2.so-al-solo-0&rating=3").await;
}

/// Critère : deux utilisateurs rattachés à des bibliothèques différentes ne
/// voient chacun que leurs favoris.
#[tokio::test]
async fn deux_utilisateurs_chacun_ses_favoris() {
    let h = hub_homes("d13-deux").await;
    ok(&h, ALICE_KEY, "star", "id=m1.so-1").await;
    ok(&h, BOB_KEY, "star", "id=m1.so-3").await;
    assert_eq!(favoris(&h, ALICE_KEY).await, vec!["m1.so-1"]);
    assert_eq!(favoris(&h, BOB_KEY).await, vec!["m2.so-3"]);
}

/// Critère : bibliothèque down → erreur propre, aucun appel.
#[tokio::test]
async fn bibliotheque_down_erreur_propre() {
    common::assert_refus_bibliotheque_down("d13-down", "star", "id=m1.so-1").await;
}

/// ADR 0005 §7 : sans bibliothèque, favoris refusés (code 50), liste vide.
#[tokio::test]
async fn sans_bibliotheque_star_refuse_et_starred2_vide() {
    let h = hub_homes("d13-carol").await;
    common::assert_refus_sans_bibliotheque(&h, "star", "id=m1.so-1").await;
    let body = ok(&h, CAROL_KEY, "getStarred2", "").await;
    assert_eq!(body["subsonic-response"]["starred2"], serde_json::json!({}));
}
