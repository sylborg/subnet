//! Tests de l'issue #77 (D12) — `scrobble` et `getNowPlaying` sur la
//! bibliothèque de rattachement (ADR 0005).
//!
//! alice est rattachée à m1, bob à m2, carol n'a pas de bibliothèque ; m2
//! porte en plus l'album `al-solo`, absent de m1 (fixture `hub_homes`).

mod common;

use std::sync::atomic::Ordering;

use common::{
    get_json, get_json_status, http_no_redirect, hub_homes, user_calls_to, values_of, ALICE_KEY,
    ALICE_ON_M1, CAROL_KEY,
};

/// Critère : le scrobble atterrit sur la bibliothèque de rattachement, avec
/// le compte délégué (jamais l'apiKey facade, jamais le compte de service).
#[tokio::test]
async fn scrobble_atterrit_sur_la_bibliotheque_avec_le_compte_delegue() {
    let h = hub_homes("d12-delegue").await;
    let body = get_json(
        &http_no_redirect(),
        &h.url(ALICE_KEY, "scrobble", "id=m1.so-3&submission=true"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok", "{body}");

    let calls = user_calls_to(&h.m1, "scrobble");
    assert_eq!(calls.len(), 1, "un scrobble sur m1");
    assert_eq!(values_of(&calls[0], "id"), vec!["so-3"]);
    assert_eq!(values_of(&calls[0], "submission"), vec!["true"]);
    assert_eq!(values_of(&calls[0], "apiKey"), vec![ALICE_ON_M1]);
    assert!(user_calls_to(&h.m2, "scrobble").is_empty(), "rien sur m2");
}

/// Critère : un id d'un autre membre ayant une occurrence chez soi (même
/// MBID) est envoyé avec l'id local de la bibliothèque.
#[tokio::test]
async fn scrobble_d_un_autre_membre_envoye_avec_l_id_local() {
    let h = hub_homes("d12-traduit").await;
    get_json(
        &http_no_redirect(),
        &h.url(ALICE_KEY, "scrobble", "id=m2.so-1"),
    )
    .await;
    let calls = user_calls_to(&h.m1, "scrobble");
    assert_eq!(values_of(&calls[0], "id"), vec!["so-1"]);
    assert!(user_calls_to(&h.m2, "scrobble").is_empty());
}

/// Critère (ADR 0005 §4) : un id hors bibliothèque est ignoré avec son
/// `time` apparié, la réponse est `ok` ; les autres ids sont transmis.
#[tokio::test]
async fn scrobble_hors_bibliotheque_ignore_avec_son_time() {
    let h = hub_homes("d12-hors").await;
    let body = get_json(
        &http_no_redirect(),
        &h.url(
            ALICE_KEY,
            "scrobble",
            "id=m2.so-al-solo-0&time=111&id=m1.so-3&time=222",
        ),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok", "{body}");
    let calls = user_calls_to(&h.m1, "scrobble");
    assert_eq!(values_of(&calls[0], "id"), vec!["so-3"]);
    assert_eq!(values_of(&calls[0], "time"), vec!["222"]);
}

/// Critère : scrobble entièrement hors bibliothèque → `ok`, aucun appel.
#[tokio::test]
async fn scrobble_tout_hors_bibliotheque_ok_sans_appel() {
    let h = hub_homes("d12-rien").await;
    let body = get_json(
        &http_no_redirect(),
        &h.url(ALICE_KEY, "scrobble", "id=m2.so-al-solo-1"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok", "{body}");
    assert!(user_calls_to(&h.m1, "scrobble").is_empty());
    assert!(user_calls_to(&h.m2, "scrobble").is_empty());
}

/// Critère : `getNowPlaying` servi par la bibliothèque, IDs composés.
#[tokio::test]
async fn get_now_playing_servi_par_la_bibliotheque_ids_composes() {
    let h = hub_homes("d12-now").await;
    let http = http_no_redirect();
    get_json(
        &http,
        &h.url(ALICE_KEY, "scrobble", "id=m1.so-1&submission=false"),
    )
    .await;
    let body = get_json(&http, &h.url(ALICE_KEY, "getNowPlaying", "")).await;
    let entry = &body["subsonic-response"]["nowPlaying"]["entry"][0];
    assert_eq!(entry["id"], "m1.so-1", "{body}");
    assert_eq!(entry["parent"], "m1.al-1");
}

/// Critère : bibliothèque down → erreur Subsonic propre, aucun appel à un
/// autre membre.
#[tokio::test]
async fn bibliotheque_down_erreur_propre_sans_repli() {
    let h = hub_homes("d12-down").await;
    h.m1.fail_ping.store(true, Ordering::SeqCst);
    h.state.registry.refresh_health(&h.state.store).await;
    let (status, body) = get_json_status(
        &http_no_redirect(),
        &h.url(ALICE_KEY, "scrobble", "id=m1.so-3"),
    )
    .await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(body["subsonic-response"]["error"]["code"], 0);
    assert!(user_calls_to(&h.m1, "scrobble").is_empty());
    assert!(user_calls_to(&h.m2, "scrobble").is_empty());
}

/// ADR 0005 §7 : sans bibliothèque, scrobble refusé (code 50), écoutes en
/// cours vides.
#[tokio::test]
async fn sans_bibliotheque_scrobble_refuse_et_now_playing_vide() {
    let h = hub_homes("d12-carol").await;
    let http = http_no_redirect();
    let (status, body) = get_json_status(&http, &h.url(CAROL_KEY, "scrobble", "id=m1.so-3")).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["subsonic-response"]["error"]["code"], 50);

    let body = get_json(&http, &h.url(CAROL_KEY, "getNowPlaying", "")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["nowPlaying"],
        serde_json::json!({})
    );
}
