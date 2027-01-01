//! Listes d'albums communes (ADR 0008) : alice est rattachée à m1, bob à m2,
//! carol n'a pas de bibliothèque.

use crate::common;

use common::{hub_homes, HomesHub, ALICE_KEY, ALICE_ON_M1, BOB_KEY, BOB_ON_M2, CAROL_KEY};
use serde_json::Value;

/// Albums de la liste `query` vue par l'utilisateur `key`.
async fn albums(h: &HomesHub, key: &str, query: &str) -> Vec<Value> {
    let body = h.ok(key, "getAlbumList2", query).await;
    body["subsonic-response"]["albumList2"]["album"]
        .as_array()
        .unwrap_or_else(|| panic!("albumList2.album attendu : {body}"))
        .clone()
}

async fn noms(h: &HomesHub, key: &str, query: &str) -> Vec<String> {
    albums(h, key, query)
        .await
        .iter()
        .map(|a| a["name"].as_str().unwrap().to_string())
        .collect()
}

/// Les écoutes des bibliothèques s'additionnent ; chacun, avec ou sans
/// bibliothèque, voit le même classement.
#[tokio::test]
async fn frequent_additionne_les_ecoutes() {
    let h = hub_homes("d16-frequent").await;
    h.m1.annotate(ALICE_ON_M1, "al-1", 3, 0);
    h.m1.annotate(ALICE_ON_M1, "al-2", 5, 0);
    h.m2.annotate(BOB_ON_M2, "al-1", 4, 0);
    for key in [ALICE_KEY, BOB_KEY, CAROL_KEY] {
        assert_eq!(
            noms(&h, key, "type=frequent").await,
            ["Album Un", "Album Deux"]
        );
    }
    assert_eq!(
        noms(&h, ALICE_KEY, "type=frequent&size=1&offset=1").await,
        ["Album Deux"]
    );
}

/// Moyenne des notes, puis nombre de notes ; la réponse ne porte aucun champ
/// propre à un utilisateur.
#[tokio::test]
async fn highest_moyenne_les_notes_sans_champ_personnel() {
    let h = hub_homes("d16-highest").await;
    h.m1.annotate(ALICE_ON_M1, "al-1", 1, 5);
    h.m1.annotate(ALICE_ON_M1, "al-2", 1, 4);
    h.m2.annotate(BOB_ON_M2, "al-1", 1, 1);
    h.m2.annotate(BOB_ON_M2, "al-solo", 1, 3);
    h.m2.annotate(BOB_ON_M2, "al-2", 9, 0);
    // al-2 : 4 ; al-1 : 3 (deux notes) ; al-solo : 3 (une note).
    let list = albums(&h, CAROL_KEY, "type=highest").await;
    let names: Vec<&str> = list.iter().filter_map(|a| a["name"].as_str()).collect();
    assert_eq!(names, ["Album Deux", "Album Un", "Solo"]);
    for a in list {
        assert!(
            a.get("userRating").is_none() && a.get("playCount").is_none(),
            "{a}"
        );
    }
}

/// Une bibliothèque en panne est sautée ; la liste reste servie.
#[tokio::test]
async fn bibliotheque_down_sautee() {
    let h = hub_homes("d16-down").await;
    h.m1.annotate(ALICE_ON_M1, "al-1", 3, 0);
    h.m2.annotate(BOB_ON_M2, "al-2", 3, 0);
    h.m1.fail_ping
        .store(true, std::sync::atomic::Ordering::SeqCst);
    h.state.registry.refresh_health(&h.state.store).await;
    assert_eq!(noms(&h, BOB_KEY, "type=frequent").await, ["Album Deux"]);
}

/// Le classement est gardé en mémoire : pas de nouvel appel dans la minute.
#[tokio::test]
async fn classement_en_cache() {
    let h = hub_homes("d16-cache").await;
    h.m1.annotate(ALICE_ON_M1, "al-1", 3, 0);
    albums(&h, ALICE_KEY, "type=frequent").await;
    let calls = h.m1.received().len() + h.m2.received().len();
    albums(&h, BOB_KEY, "type=frequent").await;
    assert_eq!(h.m1.received().len() + h.m2.received().len(), calls);
}

/// Membre Subsonic : `highest` refusé sur `getAlbumList2`, les notes viennent
/// de la vue dossiers et l'album est retrouvé par titre et artiste.
#[tokio::test]
async fn highest_d_un_subsonic_lu_par_la_vue_dossiers() {
    let h = hub_homes("d16-dossiers").await;
    h.m2.folder_ratings
        .store(true, std::sync::atomic::Ordering::SeqCst);
    h.m2.annotate(BOB_ON_M2, "al-solo", 1, 5);
    assert_eq!(noms(&h, ALICE_KEY, "type=highest").await, ["Solo"]);
}

/// Un classement périmé est servi aussitôt, puis recalculé en tâche de fond.
#[tokio::test]
async fn classement_perime_recalcule_en_fond() {
    let h = hub_homes("d16-perime").await;
    h.m1.annotate(ALICE_ON_M1, "al-1", 3, 0);
    h.m2.annotate(BOB_ON_M2, "al-1", 1, 0);
    assert_eq!(noms(&h, ALICE_KEY, "type=frequent").await, ["Album Un"]);
    h.m1.annotate(ALICE_ON_M1, "al-2", 9, 0);
    h.state.shared_lists.expire();
    assert_eq!(noms(&h, ALICE_KEY, "type=frequent").await, ["Album Un"]);
    for _ in 0..500 {
        if noms(&h, ALICE_KEY, "type=frequent").await.len() == 2 {
            return;
        }
    }
    panic!("classement jamais recalculé");
}

/// Une pochette n'est demandée qu'une fois au membre.
#[tokio::test]
async fn pochette_gardee_en_memoire() {
    let h = hub_homes("d16-pochette").await;
    let http = common::http_no_redirect();
    let url = h.url(CAROL_KEY, "getCoverArt", "id=m1.al-1&size=300");
    let fetched = || {
        let calls = [h.m1.received(), h.m2.received()].concat();
        calls.iter().filter(|(e, _)| e == "getCoverArt").count()
    };
    for _ in 0..2 {
        let resp = http.get(&url).send().await.expect("pochette");
        assert_eq!(resp.headers()["content-type"], "image/png");
        assert!(!resp.bytes().await.expect("corps").is_empty());
    }
    assert_eq!(fetched(), 1);
}
