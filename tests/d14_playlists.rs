//! Tests de l'issue #79 (D14) — playlists sur la bibliothèque de
//! rattachement (ADR 0005).
//!
//! alice est rattachée à m1, carol n'a pas de bibliothèque ; m2 porte en
//! plus l'album `al-solo`, absent de m1 (fixture `hub_homes`).

use crate::common;

use serde_json::Value;

use common::{
    get_json_status, http_no_redirect, hub_homes, user_calls_to, values_of, HomesHub, ALICE_KEY,
    BOB_KEY, CAROL_KEY,
};

/// Ids des morceaux de la playlist `id` vue par alice.
async fn morceaux(h: &HomesHub, id: &str) -> Vec<String> {
    let body = h.ok(ALICE_KEY, "getPlaylist", &format!("id={id}")).await;
    body["subsonic-response"]["playlist"]["entry"]
        .as_array()
        .unwrap_or_else(|| panic!("playlist.entry attendu : {body}"))
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect()
}

/// Critères : `createPlaylist`, `getPlaylists`, `getPlaylist` servis par la
/// bibliothèque, ids composés ; un morceau d'un autre membre ayant une
/// occurrence chez soi est ajouté avec l'id local.
#[tokio::test]
async fn create_get_playlists_ids_composes_et_traduits() {
    let h = hub_homes("d14-create").await;
    let body = h
        .ok(
            ALICE_KEY,
            "createPlaylist",
            "name=Mix&songId=m1.so-1&songId=m2.so-2",
        )
        .await;
    assert_eq!(body["subsonic-response"]["playlist"]["id"], "m1.pl-1");
    let calls = user_calls_to(&h.m1, "createPlaylist");
    assert_eq!(values_of(&calls[0], "songId"), vec!["so-1", "so-2"]);

    let body = h.ok(ALICE_KEY, "getPlaylists", "").await;
    let lists = &body["subsonic-response"]["playlists"]["playlist"];
    assert_eq!(lists[0]["id"], "m1.pl-1", "{body}");
    assert_eq!(lists[0]["name"], "Mix");
    assert_eq!(morceaux(&h, "m1.pl-1").await, vec!["m1.so-1", "m1.so-2"]);
}

/// Critères : `updatePlaylist` (ajout d'un morceau d'un autre membre avec
/// l'id local, retrait par index) puis `deletePlaylist`.
#[tokio::test]
async fn update_puis_delete_playlist() {
    let h = hub_homes("d14-update").await;
    h.ok(ALICE_KEY, "createPlaylist", "name=Mix&songId=m1.so-1")
        .await;
    h.ok(
        ALICE_KEY,
        "updatePlaylist",
        "playlistId=m1.pl-1&songIdToAdd=m2.so-3&songIndexToRemove=0",
    )
    .await;
    let calls = user_calls_to(&h.m1, "updatePlaylist");
    assert_eq!(values_of(&calls[0], "playlistId"), vec!["pl-1"]);
    assert_eq!(values_of(&calls[0], "songIdToAdd"), vec!["so-3"]);
    assert_eq!(morceaux(&h, "m1.pl-1").await, vec!["m1.so-3"]);

    h.ok(ALICE_KEY, "deletePlaylist", "id=m1.pl-1").await;
    let body = h.ok(ALICE_KEY, "getPlaylists", "").await;
    assert_eq!(
        body["subsonic-response"]["playlists"]["playlist"],
        serde_json::json!([])
    );
}

/// Critère : ajout d'un morceau hors bibliothèque → requête entière refusée
/// (code 70), jamais d'ajout partiel.
#[tokio::test]
async fn ajout_hors_bibliotheque_refuse_toute_la_requete() {
    let h = hub_homes("d14-hors").await;
    h.ok(ALICE_KEY, "createPlaylist", "name=Mix&songId=m1.so-1")
        .await;
    common::assert_refus_hors_bibliotheque(
        &h,
        "updatePlaylist",
        "playlistId=m1.pl-1&songIdToAdd=m1.so-2&songIdToAdd=m2.so-al-solo-0",
    )
    .await;
    assert_eq!(morceaux(&h, "m1.pl-1").await, vec!["m1.so-1"]);
}

/// Critère : corps `formPost` volumineux (nombreux `songIdToAdd`) accepté.
#[tokio::test]
async fn form_post_volumineux_accepte() {
    let h = hub_homes("d14-formpost").await;
    h.ok(ALICE_KEY, "createPlaylist", "name=Gros").await;
    let n = 1000;
    let body = format!("playlistId=m1.pl-1{}", "&songIdToAdd=m1.so-2".repeat(n));
    let resp = http_no_redirect()
        .post(h.url(ALICE_KEY, "updatePlaylist", ""))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .expect("POST formPost");
    let json: Value = resp.json().await.expect("réponse JSON");
    assert_eq!(json["subsonic-response"]["status"], "ok", "{json}");
    let calls = user_calls_to(&h.m1, "updatePlaylist");
    assert_eq!(values_of(&calls[0], "songIdToAdd").len(), n);
}

/// alice (m1) voit la playlist que bob a créée sur m2, en lecture seule.
#[tokio::test]
async fn playlist_d_un_autre_membre_lisible() {
    let h = hub_homes("d14-lecture").await;
    h.ok(BOB_KEY, "createPlaylist", "name=Bob&songId=m2.so-1")
        .await;

    let body = h.ok(ALICE_KEY, "getPlaylists", "").await;
    let list = &body["subsonic-response"]["playlists"]["playlist"][0];
    assert_eq!(list["id"], "m2.pl-1", "{body}");
    assert_eq!(list["readonly"], true, "{body}");
    assert_eq!(morceaux(&h, "m2.pl-1").await, vec!["m2.so-1"]);
}

/// Toute écriture sur la playlist d'un autre membre est refusée (code 50)
/// sans appel.
#[tokio::test]
async fn playlist_d_un_autre_membre_non_modifiable() {
    let h = hub_homes("d14-ro").await;
    for (endpoint, query) in [
        ("createPlaylist", "playlistId=m2.pl-1&songId=m1.so-1"),
        ("updatePlaylist", "playlistId=m2.pl-1&name=X"),
        ("deletePlaylist", "id=m2.pl-1"),
    ] {
        let url = h.url(ALICE_KEY, endpoint, query);
        let (status, body) = get_json_status(&http_no_redirect(), &url).await;
        assert_eq!(status, 403, "{body}");
        assert_eq!(body["subsonic-response"]["error"]["code"], 50);
        assert!(user_calls_to(&h.m1, endpoint).is_empty(), "{endpoint}");
        assert!(user_calls_to(&h.m2, endpoint).is_empty(), "{endpoint}");
    }
}

/// Bibliothèque down → erreur propre, aucun appel (ADR 0005 §6).
#[tokio::test]
async fn bibliotheque_down_erreur_propre() {
    common::assert_refus_bibliotheque_down("d14-down", "createPlaylist", "name=Mix").await;
}

/// ADR 0005 §7 : sans bibliothèque, création refusée (code 50), liste vide.
#[tokio::test]
async fn sans_bibliotheque_creation_refusee_et_liste_vide() {
    let h = hub_homes("d14-carol").await;
    common::assert_refus_sans_bibliotheque(&h, "createPlaylist", "name=Mix").await;
    let body = h.ok(CAROL_KEY, "getPlaylists", "").await;
    assert_eq!(
        body["subsonic-response"]["playlists"]["playlist"],
        serde_json::json!([])
    );
}
