//! Tests dédiés de l'issue #14 ([D2] Browse fédéré) : `getArtists`,
//! `getArtist`, `getAlbumList`, `getAlbumList2`, `getAlbum` servis **depuis
//! l'index global** (ADR 0003 option 1), avec IDs composés `membre.idLocal`
//! et dédoublonnage inter-membres par groupe de réconciliation.
//!
//! Couvre les critères d'acceptation :
//! - navigation artiste → albums → morceaux **sur tout le cluster** ;
//! - doublons inter-membres fusionnés (mêmes contenus sur m1 et m2 →
//!   1 entrée exposée, occurrence représentative) ;
//! - IDs composés partout (aucun ID « nu » dans les réponses) ;
//! - `getAlbum`/`getArtist` avec un id inconnu de l'index → 404, code 70 ;
//! - index vide (pas de scan) → listes vides, pas d'erreur.

mod common;

use serde_json::Value;

use common::{get_json, get_json_status, http_no_redirect, hub_fresh, rest};

const ENV_A: &str = "SUBNET_D2_TEST_A_PASSWORD";
const ENV_B: &str = "SUBNET_D2_TEST_B_PASSWORD";

/// Extrait récursivement tous les champs `id`/`parent`/`albumId`/`artistId`/
/// `coverArt` d'une réponse et assert qu'ils sont tous composés (avec '.').
fn assert_tous_les_ids_sont_composes(v: &Value, chemin: &str) {
    match v {
        Value::Object(map) => {
            for (k, val) in map {
                if matches!(
                    k.as_str(),
                    "id" | "parent" | "albumId" | "artistId" | "coverArt"
                ) {
                    if let Some(s) = val.as_str() {
                        assert!(
                            s.contains('.') && !s.starts_with('.') && !s.ends_with('.'),
                            "ID non composé '{s}' en {chemin}.{k}"
                        );
                    }
                } else {
                    assert_tous_les_ids_sont_composes(val, &format!("{chemin}.{k}"));
                }
            }
        }
        Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                assert_tous_les_ids_sont_composes(item, &format!("{chemin}[{i}]"));
            }
        }
        _ => {}
    }
}

/// `getArtists` : artistes du cluster dédoublonnés (m1 et m2 ont les mêmes
/// artistes → 2 entrées, pas 4), IDs composés, index alphabétique.
#[tokio::test]
async fn get_artists_deduplique_inter_membres_avec_ids_composes() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d2").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getArtists", "")).await;
    let sr = &body["subsonic-response"];
    assert_eq!(sr["status"], "ok");
    let index = sr["artists"]["index"].as_array().unwrap();
    // « Artiste A » et « Artiste B » commencent par la même lettre → 1 groupe "A".
    let names: Vec<&str> = index.iter().map(|g| g["name"].as_str().unwrap()).collect();
    assert_eq!(names, vec!["A"]);
    let mut all_artists: Vec<&Value> = index
        .iter()
        .flat_map(|g| g["artist"].as_array().unwrap().iter())
        .collect();
    all_artists.sort_by_key(|a| a["id"].as_str().unwrap().to_string());
    // 2 artistes dédoublonnés (présents sur m1 ET m2), occurrence
    // représentative = m1 (ordre du manifeste).
    assert_eq!(
        all_artists.len(),
        2,
        "pas de doublon inter-membres: {all_artists:?}"
    );
    assert_eq!(all_artists[0]["id"], "m1.ar-1");
    assert_eq!(all_artists[0]["name"], "Artiste A");
    assert_eq!(all_artists[0]["musicBrainzId"], "mbid-artiste-a");
    assert_eq!(all_artists[1]["id"], "m1.ar-2");
    assert_eq!(all_artists[1]["name"], "Artiste B");
    assert_tous_les_ids_sont_composes(&body, "$");
}

/// Navigation fédérée : `getArtist?id=m1.ar-1` → l'artiste + **tous ses
/// albums sur tout le cluster** (al-1 présent sur m1 et m2 → 1 album).
#[tokio::test]
async fn get_artist_renvoie_les_albums_de_tout_le_cluster() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d2").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getArtist", "id=m1.ar-1")).await;
    let artist = &body["subsonic-response"]["artist"];
    assert_eq!(artist["id"], "m1.ar-1");
    assert_eq!(artist["name"], "Artiste A");
    assert_eq!(
        artist["albumCount"], 1,
        "un seul album pour Artiste A (al-1, dédoublonné m1+m2)"
    );
    let albums = artist["album"].as_array().unwrap();
    assert_eq!(albums.len(), 1);
    assert_eq!(albums[0]["id"], "m1.al-1");
    assert_eq!(albums[0]["name"], "Album Un");
    assert_eq!(albums[0]["artistId"], "m1.ar-1");
    assert_eq!(albums[0]["musicBrainzId"], "mbid-album-1");
    assert_tous_les_ids_sont_composes(&body, "$");
}

/// `getAlbumList2` : albums du cluster dédoublonnés (2 albums, pas 4),
/// tri alphabétique avec `type=alphabeticalByName`, pagination size/offset.
#[tokio::test]
async fn get_album_list2_deduplique_et_pagine() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d2").await;
    let http = http_no_redirect();

    let body = get_json(
        &http,
        &rest(
            &hub,
            "getAlbumList2",
            "type=alphabeticalByName&size=10&offset=0",
        ),
    )
    .await;
    let albums = body["subsonic-response"]["albumList2"]["album"]
        .as_array()
        .unwrap();
    assert_eq!(albums.len(), 2, "2 albums dédoublonnés (m1+m2): {albums:?}");
    assert_eq!(
        albums[0]["id"], "m1.al-2",
        "tri alphabétique : Album Deux d'abord"
    );
    assert_eq!(albums[1]["id"], "m1.al-1");
    assert_tous_les_ids_sont_composes(&body, "$");

    // Pagination : size=1&offset=1 → le deuxième album.
    let body = get_json(
        &http,
        &rest(
            &hub,
            "getAlbumList2",
            "type=alphabeticalByName&size=1&offset=1",
        ),
    )
    .await;
    let albums = body["subsonic-response"]["albumList2"]["album"]
        .as_array()
        .unwrap();
    assert_eq!(albums.len(), 1);
    assert_eq!(albums[0]["id"], "m1.al-1", "offset=1 → deuxième album");
}

/// Navigation complète artiste → albums → morceaux sur tout le cluster :
/// `getAlbum?id=m1.al-1` → 3 morceaux dédoublonnés (so-1 en MBID, so-2/so-3
/// en heuristique, tous présents sur m1 et m2).
#[tokio::test]
async fn get_album_renvoie_les_morceaux_de_tout_le_cluster_dedupliques() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d2").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getAlbum", "id=m1.al-1")).await;
    let album = &body["subsonic-response"]["album"];
    assert_eq!(album["id"], "m1.al-1");
    assert_eq!(album["name"], "Album Un");
    assert_eq!(album["songCount"], 3);
    let songs = album["song"].as_array().unwrap();
    assert_eq!(songs.len(), 3, "3 morceaux dédoublonnés (m1+m2): {songs:?}");
    assert_eq!(songs[0]["id"], "m1.so-1");
    assert_eq!(songs[0]["title"], "Love Song");
    assert_eq!(songs[0]["musicBrainzId"], "mbid-song-1");
    assert_eq!(songs[0]["parent"], "m1.al-1");
    assert_eq!(songs[0]["albumId"], "m1.al-1");
    assert_eq!(songs[0]["coverArt"], "m1.al-1");
    assert_eq!(songs[0]["artist"], "Artiste A");
    assert_eq!(songs[0]["album"], "Album Un");
    assert_tous_les_ids_sont_composes(&body, "$");
}

/// `getArtist` / `getAlbum` avec un id inconnu de l'index → 404, code
/// Subsonic 70 (data not found), pas une erreur interne.
#[tokio::test]
async fn get_artist_et_album_id_inconnu_renvoient_404_code_70() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d2").await;
    let http = http_no_redirect();

    for endpoint in ["getArtist", "getAlbum"] {
        let (status, body) = get_json_status(&http, &rest(&hub, endpoint, "id=m1.inconnu-9")).await;
        assert_eq!(status, 404, "{endpoint} id inconnu → 404");
        assert_eq!(body["subsonic-response"]["status"], "failed");
        assert_eq!(body["subsonic-response"]["error"]["code"], 70, "{endpoint}");
    }
}

/// Index vide (pas de scan) : les agrégats répondent `ok` avec des listes
/// vides — dégradation propre, pas d'erreur (invariant §4).
#[tokio::test]
async fn index_vide_repond_ok_avec_listes_vides() {
    let (members, _stubs) = common::two_pure_stub_members(ENV_A, ENV_B).await;
    let (hub, _state) = hub_fresh(members, "d2-vide").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getArtists", "")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["artists"]["index"],
        serde_json::json!([])
    );

    let body = get_json(
        &http,
        &rest(&hub, "getAlbumList2", "type=alphabeticalByName"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["albumList2"]["album"],
        serde_json::json!([])
    );
}
