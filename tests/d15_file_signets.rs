//! Tests de l'issue #80 (D15) — file de lecture (`savePlayQueue`/
//! `getPlayQueue`) et signets (`createBookmark`/`getBookmarks`/
//! `deleteBookmark`) sur la bibliothèque de rattachement (ADR 0005).
//!
//! alice est rattachée à m1, carol n'a pas de bibliothèque ; m2 porte en
//! plus l'album `al-solo`, absent de m1 (fixture `hub_homes`).

use crate::common;

use serde_json::json;

use common::{hub_homes, user_calls_to, values_of, ALICE_KEY, CAROL_KEY};

/// Critère : `savePlayQueue` atterrit sur la bibliothèque, ids (`id`
/// multiples, `current`) traduits ; `getPlayQueue` réécrit les ids, morceau
/// courant compris.
#[tokio::test]
async fn file_de_lecture_ids_traduits_et_reecrits() {
    let h = hub_homes("d15-file").await;
    h.ok(
        ALICE_KEY,
        "savePlayQueue",
        "id=m1.so-1&id=m2.so-2&current=m2.so-2&position=1234",
    )
    .await;
    let calls = user_calls_to(&h.m1, "savePlayQueue");
    assert_eq!(values_of(&calls[0], "id"), vec!["so-1", "so-2"]);
    assert_eq!(values_of(&calls[0], "current"), vec!["so-2"]);
    assert_eq!(values_of(&calls[0], "position"), vec!["1234"]);

    let body = h.ok(ALICE_KEY, "getPlayQueue", "").await;
    let queue = &body["subsonic-response"]["playQueue"];
    assert_eq!(queue["entry"][0]["id"], "m1.so-1", "{body}");
    assert_eq!(queue["entry"][1]["id"], "m1.so-2");
    assert_eq!(queue["current"], "m1.so-2");
    assert_eq!(queue["position"], 1234);
}

/// Critère (ADR 0005 §4) : morceau hors bibliothèque dans la file → file
/// entière refusée (code 70), sans appel.
#[tokio::test]
async fn file_avec_morceau_hors_bibliotheque_refusee() {
    let h = hub_homes("d15-file-hors").await;
    common::assert_refus_hors_bibliotheque(
        &h,
        "savePlayQueue",
        "id=m1.so-1&id=m2.so-al-solo-0&current=m1.so-1",
    )
    .await;
}

/// Critère : signets créés, lus (ids réécrits) et supprimés sur la
/// bibliothèque, id d'un autre membre traduit.
#[tokio::test]
async fn signets_crees_lus_et_supprimes() {
    let h = hub_homes("d15-signets").await;
    h.ok(ALICE_KEY, "createBookmark", "id=m2.so-1&position=5000")
        .await;
    let calls = user_calls_to(&h.m1, "createBookmark");
    assert_eq!(values_of(&calls[0], "id"), vec!["so-1"]);

    let body = h.ok(ALICE_KEY, "getBookmarks", "").await;
    let bookmark = &body["subsonic-response"]["bookmarks"]["bookmark"][0];
    assert_eq!(bookmark["entry"]["id"], "m1.so-1", "{body}");
    assert_eq!(bookmark["position"], 5000);

    h.ok(ALICE_KEY, "deleteBookmark", "id=m1.so-1").await;
    let body = h.ok(ALICE_KEY, "getBookmarks", "").await;
    assert_eq!(
        body["subsonic-response"]["bookmarks"]["bookmark"],
        json!([])
    );
}

/// Critère : signet sur un morceau hors bibliothèque refusé (code 70).
#[tokio::test]
async fn signet_hors_bibliotheque_refuse() {
    let h = hub_homes("d15-signet-hors").await;
    common::assert_refus_hors_bibliotheque(&h, "createBookmark", "id=m2.so-al-solo-0&position=1")
        .await;
}

/// Bibliothèque down → erreur propre, aucun appel (ADR 0005 §6).
#[tokio::test]
async fn bibliotheque_down_erreur_propre() {
    common::assert_refus_bibliotheque_down("d15-down", "savePlayQueue", "id=m1.so-1").await;
}

/// ADR 0005 §7 : sans bibliothèque, écritures refusées (code 50), lectures
/// vides.
#[tokio::test]
async fn sans_bibliotheque_ecritures_refusees_et_lectures_vides() {
    let h = hub_homes("d15-carol").await;
    common::assert_refus_sans_bibliotheque(&h, "savePlayQueue", "id=m1.so-1").await;
    common::assert_refus_sans_bibliotheque(&h, "createBookmark", "id=m1.so-1&position=1").await;
    let body = h.ok(CAROL_KEY, "getPlayQueue", "").await;
    assert!(
        body["subsonic-response"].get("playQueue").is_none(),
        "{body}"
    );
    let body = h.ok(CAROL_KEY, "getBookmarks", "").await;
    assert_eq!(body["subsonic-response"]["bookmarks"], json!({}));
}
