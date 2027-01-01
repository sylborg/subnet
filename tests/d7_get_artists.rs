//! Test dédié de l'issue #50 ([D7] Bug getArtists : `merge_artists` ignorait
//! les membres au-delà du premier).
//!
//! Le bug de fusion JSON multi-membres a disparu avec la bascule de
//! `getArtists` sur l'index global (#14 / D2, ADR 0003 option 1). Ce test
//! verrouille le critère de l'issue : `getArtists` à 2 membres renvoie les
//! artistes des **deux** membres fusionnés — y compris un artiste présent
//! uniquement sur le 2e membre, exactement le cas que l'ancien
//! `merge_artists` perdait (le `let … else { return; }` sortait à chaque
//! fois, aucun test à 2 membres ne couvrait getArtists).

use crate::common;

use common::{get_json, http_no_redirect, rest};

const ENV_A: &str = "SUBNET_D7_TEST_A_PASSWORD";
const ENV_B: &str = "SUBNET_D7_TEST_B_PASSWORD";

/// `getArtists` à 2 membres : les artistes des deux membres sont fusionnés
/// (artiste présent uniquement sur m2 inclus), dédoublonnés par groupe de
/// réconciliation, IDs composés.
#[tokio::test]
async fn get_artists_fusionne_les_artistes_des_deux_membres() {
    let (members, stubs) = common::two_pure_stub_members(ENV_A, ENV_B).await;
    // Un album, donc un artiste (`ar-9`), présent **uniquement** sur m2.
    stubs[1].add_album("al-9", "Album Neuf", "ar-9", 2024, 1);
    let (hub, _state) = common::hub_scanned(members, "d7").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getArtists", "")).await;
    let sr = &body["subsonic-response"];
    assert_eq!(sr["status"], "ok");
    let all: Vec<&serde_json::Value> = sr["artists"]["index"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["artist"].as_array().unwrap().iter())
        .collect();
    let ids: Vec<&str> = all.iter().map(|a| a["id"].as_str().unwrap()).collect();
    // Artistes communs aux deux membres : dédoublonnés, occurrence
    // représentative = m1 (ordre du manifeste).
    assert!(ids.contains(&"m1.ar-1"), "artistes: {ids:?}");
    assert!(ids.contains(&"m1.ar-2"), "artistes: {ids:?}");
    // Artiste présent uniquement sur le 2e membre : fusionné (perdu par
    // l'ancien bug merge_artists).
    let ar9 = all
        .iter()
        .find(|a| a["id"] == "m2.ar-9")
        .expect("l'artiste du 2e membre seul doit apparaître");
    assert_eq!(ar9["name"], "Artiste Ajouté");
    assert_eq!(all.len(), 3, "pas de doublon inter-membres : {ids:?}");
}
