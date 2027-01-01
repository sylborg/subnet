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

use crate::common;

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
    // Métadonnées reprises du membre par le scan.
    assert_eq!(songs[0]["track"], 1);
    assert_eq!(songs[0]["discNumber"], 1);
    assert_eq!(songs[0]["duration"], 180);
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

/// `getSong` rend le morceau demandé, même si un autre membre en détient la
/// copie représentative du groupe.
#[tokio::test]
async fn get_song_renvoie_le_morceau_demande() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d2-song").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getSong", "id=m2.so-1")).await;
    let song = &body["subsonic-response"]["song"];
    assert_eq!(song["id"], "m2.so-1");
    assert_eq!(song["title"], "Love Song");
    assert_eq!(song["albumId"], "m2.al-1");
    assert_eq!(song["duration"], 180);
    assert_tous_les_ids_sont_composes(&body, "$");
}

/// `getSong` : id inconnu, ou désignant un album → 404, code 70.
#[tokio::test]
async fn get_song_refuse_un_id_qui_nest_pas_un_morceau() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d2-nosong").await;
    let http = http_no_redirect();

    for id in ["m1.inconnu-9", "m1.al-1"] {
        let (status, body) =
            get_json_status(&http, &rest(&hub, "getSong", &format!("id={id}"))).await;
        assert_eq!(status, 404, "{id}");
        assert_eq!(body["subsonic-response"]["error"]["code"], 70, "{id}");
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

// --- Ordre des morceaux, pistes homonymes, critères de getAlbumList2 ---

use subnet::domain::{LocalId, MemberId};
use subnet::index::model::{EntryKind, IndexEntry, MatchStatus, MediaInfo};

/// Entrée d'index du membre `m1` écrite directement dans le store (données
/// précises sans dépendre du catalogue du stub).
fn entry(kind: EntryKind, local: &str, parent: Option<&str>, title: &str) -> IndexEntry {
    IndexEntry {
        kind,
        mbid: None,
        member: MemberId("m1".into()),
        local_id: LocalId(local.into()),
        parent_local_id: parent.map(|p| LocalId(p.into())),
        title: title.into(),
        artist: "Artiste X".into(),
        album: "Album X".into(),
        year: Some(1997),
        match_status: MatchStatus::Heuristic,
        entry_key: String::new(),
        score: None,
        media: MediaInfo::default(),
    }
}

fn piste(local: &str, title: &str, disc: i64, track: i64) -> IndexEntry {
    let mut e = entry(EntryKind::Track, local, Some("al-x"), title);
    e.media = MediaInfo {
        track: Some(track),
        disc: Some(disc),
        duration: Some(200 + track),
        created: None,
        cover_art: None,
    };
    e
}

/// Hub non scanné dont l'index contient exactement `entries`.
async fn hub_avec_index(tag: &str, entries: &[IndexEntry]) -> (String, subnet::app::AppState) {
    let (members, _stubs) = common::two_pure_stub_members(ENV_A, ENV_B).await;
    let (hub, state) = hub_fresh(members, tag).await;
    state
        .store
        .upsert_batch(entries, "scan-test")
        .await
        .expect("index de test");
    (hub, state)
}

fn titres(songs: &Value) -> Vec<String> {
    songs
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_str().unwrap().to_string())
        .collect()
}

/// `getAlbum` : morceaux triés par disque puis piste (et non par id local,
/// arbitraire chez Navidrome), avec `track`/`discNumber`/`duration` exposés.
#[tokio::test]
async fn get_album_ordonne_les_morceaux_par_disque_et_piste() {
    let (hub, _state) = hub_avec_index(
        "d2-ordre",
        &[
            entry(EntryKind::Album, "al-x", None, "Album X"),
            piste("a", "Deuxième disque", 2, 1),
            piste("b", "Piste deux", 1, 2),
            piste("c", "Piste un", 1, 1),
        ],
    )
    .await;
    let body = get_json(&http_no_redirect(), &rest(&hub, "getAlbum", "id=m1.al-x")).await;
    let songs = &body["subsonic-response"]["album"]["song"];
    assert_eq!(titres(songs), vec!["m1.c", "m1.b", "m1.a"]);
    assert_eq!(songs[0]["track"], 1);
    assert_eq!(songs[0]["discNumber"], 1);
    assert_eq!(songs[0]["duration"], 201);
    assert_eq!(songs[2]["discNumber"], 2);
}

/// Pistes distinctes d'un même album avec mêmes titre/artiste/année (même
/// clé heuristique) : toutes exposées, jamais fusionnées entre elles.
#[tokio::test]
async fn get_album_garde_les_pistes_homonymes_d_un_meme_album() {
    let (hub, _state) = hub_avec_index(
        "d2-homonymes",
        &[
            entry(EntryKind::Album, "al-x", None, "Album X"),
            piste("u1", "Untitled", 1, 1),
            piste("u2", "Untitled", 1, 2),
            piste("u3", "Untitled", 1, 3),
        ],
    )
    .await;
    let body = get_json(&http_no_redirect(), &rest(&hub, "getAlbum", "id=m1.al-x")).await;
    let album = &body["subsonic-response"]["album"];
    assert_eq!(album["songCount"], 3);
    assert_eq!(titres(&album["song"]), vec!["m1.u1", "m1.u2", "m1.u3"]);
}

fn ids_albums(body: &Value) -> Vec<String> {
    body["subsonic-response"]["albumList2"]["album"]
        .as_array()
        .unwrap_or_else(|| panic!("albumList2 attendu : {body}"))
        .iter()
        .map(|a| a["id"].as_str().unwrap().to_string())
        .collect()
}

/// `type=newest` : date d'ajout décroissante (stub : al-1 ajouté en 2020,
/// al-2 en 2021).
#[tokio::test]
async fn get_album_list2_newest_trie_par_date_d_ajout() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d2").await;
    let body = get_json(
        &http_no_redirect(),
        &rest(&hub, "getAlbumList2", "type=newest"),
    )
    .await;
    assert_eq!(ids_albums(&body), vec!["m1.al-2", "m1.al-1"]);
    assert_eq!(
        body["subsonic-response"]["albumList2"]["album"][0]["created"],
        "2021-01-01T00:00:00Z"
    );
}

/// `type=byYear` : bornes inclusives ; `fromYear > toYear` → ordre décroissant.
#[tokio::test]
async fn get_album_list2_by_year_filtre_et_ordonne() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d2").await;
    let http = http_no_redirect();
    let q = |p: &str| rest(&hub, "getAlbumList2", p);
    let body = get_json(&http, &q("type=byYear&fromYear=2021&toYear=2021")).await;
    assert_eq!(ids_albums(&body), vec!["m1.al-2"]);
    let body = get_json(&http, &q("type=byYear&fromYear=2020&toYear=2021")).await;
    assert_eq!(ids_albums(&body), vec!["m1.al-1", "m1.al-2"]);
    let body = get_json(&http, &q("type=byYear&fromYear=2021&toYear=2020")).await;
    assert_eq!(ids_albums(&body), vec!["m1.al-2", "m1.al-1"]);
}

/// Critères sans donnée indexée (genre ; écoutes et favoris d'un utilisateur
/// sans bibliothèque de rattachement) : liste vide, pas la liste
/// alphabétique sous un autre nom.
#[tokio::test]
async fn get_album_list2_criteres_sans_donnees_renvoient_une_liste_vide() {
    let (hub, _state, _stubs) = common::hub_2_pure_stubs_scanned(ENV_A, ENV_B, "d2").await;
    let http = http_no_redirect();
    for t in [
        "recent",
        "frequent",
        "highest",
        "starred",
        "byGenre&genre=Stub",
    ] {
        let body = get_json(&http, &rest(&hub, "getAlbumList2", &format!("type={t}"))).await;
        assert_eq!(body["subsonic-response"]["status"], "ok", "{t}");
        assert!(ids_albums(&body).is_empty(), "{t} : liste vide attendue");
    }
}

/// `type` absent ou inconnu : erreur code 10 (paramètre requis, spec).
#[tokio::test]
async fn get_album_list2_sans_type_valide_renvoie_code_10() {
    let (hub, _state) = hub_avec_index("d2-type", &[]).await;
    let http = http_no_redirect();
    for q in ["", "type=inconnu"] {
        let (status, body) = get_json_status(&http, &rest(&hub, "getAlbumList2", q)).await;
        assert_eq!(status, 400, "{q}");
        assert_eq!(body["subsonic-response"]["error"]["code"], 10, "{q}");
    }
}

/// `type=random` sans `size` : 10 albums (défaut de la spec), distincts,
/// tirés du catalogue indexé.
#[tokio::test]
async fn get_album_list2_random_renvoie_10_albums_distincts_par_defaut() {
    let albums: Vec<IndexEntry> = (0..12)
        .map(|i| {
            entry(
                EntryKind::Album,
                &format!("al-{i}"),
                None,
                &format!("Album {i}"),
            )
        })
        .collect();
    let (hub, _state) = hub_avec_index("d2-random", &albums).await;
    let body = get_json(
        &http_no_redirect(),
        &rest(&hub, "getAlbumList2", "type=random"),
    )
    .await;
    let mut ids = ids_albums(&body);
    assert_eq!(ids.len(), 10);
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 10, "albums distincts");
    assert!(ids.iter().all(|id| id.starts_with("m1.al-")));
}

/// Les listes d'albums (`getAlbumList2`, `getArtist`, `search3`) exposent
/// `songCount` comme `getAlbum` — sinon les clients affichent « 0 morceaux »
/// alors que l'album en contient (bug remonté sur Substreamer : « Amnesiac »
/// à 0 morceaux dans la liste, morceaux visibles en cliquant dessus).
#[tokio::test]
async fn les_listes_d_albums_exposent_song_count() {
    let entries = vec![
        entry(EntryKind::Artist, "ar-1", None, "Artiste X"),
        entry(EntryKind::Album, "al-1", Some("ar-1"), "Album Un"),
        entry(EntryKind::Album, "al-2", Some("ar-1"), "Album Deux"),
        entry(EntryKind::Track, "s1", Some("al-1"), "Un"),
        entry(EntryKind::Track, "s2", Some("al-1"), "Deux"),
        entry(EntryKind::Track, "s3", Some("al-1"), "Trois"),
        entry(EntryKind::Track, "s4", Some("al-2"), "Quatre"),
        entry(EntryKind::Track, "s5", Some("al-2"), "Cinq"),
    ];
    let (hub, _state) = hub_avec_index("d2-songcount", &entries).await;
    let http = http_no_redirect();

    let body = get_json(
        &http,
        &rest(&hub, "getAlbumList2", "type=alphabeticalByName&size=10"),
    )
    .await;
    let albums = body["subsonic-response"]["albumList2"]["album"]
        .as_array()
        .unwrap();
    let count = |name: &str| {
        albums
            .iter()
            .find(|a| a["name"] == name)
            .unwrap_or_else(|| panic!("album {name} absent"))["songCount"]
            .as_i64()
            .unwrap_or(-1)
    };
    assert_eq!(count("Album Un"), 3, "getAlbumList2");
    assert_eq!(count("Album Deux"), 2, "getAlbumList2");

    let body = get_json(&http, &rest(&hub, "getArtist", "id=m1.ar-1")).await;
    let albums = body["subsonic-response"]["artist"]["album"]
        .as_array()
        .unwrap();
    let count = |name: &str| {
        albums
            .iter()
            .find(|a| a["name"] == name)
            .unwrap_or_else(|| panic!("album {name} absent"))["songCount"]
            .as_i64()
            .unwrap_or(-1)
    };
    assert_eq!(count("Album Un"), 3, "getArtist");
    assert_eq!(count("Album Deux"), 2, "getArtist");

    let body = get_json(&http, &rest(&hub, "search3", "query=Album")).await;
    let albums = body["subsonic-response"]["searchResult3"]["album"]
        .as_array()
        .unwrap();
    let count = |name: &str| {
        albums
            .iter()
            .find(|a| a["name"] == name)
            .unwrap_or_else(|| panic!("album {name} absent"))["songCount"]
            .as_i64()
            .unwrap_or(-1)
    };
    assert_eq!(count("Album Un"), 3, "search3");
    assert_eq!(count("Album Deux"), 2, "search3");
}

/// `getArtists` et `search3` exposent `albumCount` sur chaque artiste
/// (dédoublonné comme `getArtist`) — sinon les clients affichent
/// « 0 albums » dans les listes d'artistes.
#[tokio::test]
async fn les_listes_d_artistes_exposent_album_count() {
    let entries = vec![
        entry(EntryKind::Artist, "ar-1", None, "Artiste X"),
        entry(EntryKind::Album, "al-1", Some("ar-1"), "Album Un"),
        entry(EntryKind::Album, "al-2", Some("ar-1"), "Album Deux"),
        entry(EntryKind::Track, "s1", Some("al-1"), "Un"),
    ];
    let (hub, _state) = hub_avec_index("d2-albumcount", &entries).await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getArtists", "")).await;
    let artists: Vec<&Value> = body["subsonic-response"]["artists"]["index"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|g| g["artist"].as_array().unwrap().iter())
        .collect();
    let a = artists
        .iter()
        .find(|a| a["name"] == "Artiste X")
        .expect("artiste X");
    assert_eq!(a["albumCount"], 2, "getArtists");

    let body = get_json(&http, &rest(&hub, "search3", "query=Artiste")).await;
    let artists = body["subsonic-response"]["searchResult3"]["artist"]
        .as_array()
        .unwrap();
    assert_eq!(artists.len(), 1);
    assert_eq!(artists[0]["albumCount"], 2, "search3");

    // Cohérence liste / détail : getArtist sert le même nombre d'albums.
    let body = get_json(&http, &rest(&hub, "getArtist", "id=m1.ar-1")).await;
    let artist = &body["subsonic-response"]["artist"];
    assert_eq!(artist["albumCount"], 2);
    assert_eq!(artist["album"].as_array().unwrap().len(), 2);
}

/// `getAlbum(id)` ne sert que les morceaux des occurrences de **cet** album :
/// si un autre album du même membre partage la clé de réconciliation (même
/// titre/artiste/année normalisés), ses morceaux ne doivent pas se mélanger
/// dans la page album (bug Substreamer : morceaux d'un autre album affichés
/// chez l'album demandé).
#[tokio::test]
async fn get_album_ne_melange_pas_les_morceaux_d_un_autre_album_du_groupe() {
    let entries = vec![
        entry(EntryKind::Album, "al-1", Some("ar-1"), "Album X"),
        // Même titre/artiste/année que al-1 → même entry_key (groupe partagé).
        entry(EntryKind::Album, "al-2", Some("ar-1"), "Album X"),
        entry(EntryKind::Track, "so-9", Some("al-1"), "Song"),
        // Même morceau (même clé), mais parent = l'autre album du groupe.
        entry(EntryKind::Track, "so-1", Some("al-2"), "Song"),
    ];
    let (hub, _state) = hub_avec_index("d2-melange", &entries).await;
    let body = get_json(&http_no_redirect(), &rest(&hub, "getAlbum", "id=m1.al-1")).await;
    let album = &body["subsonic-response"]["album"];
    assert_eq!(album["id"], "m1.al-1");
    assert_eq!(
        titres(&album["song"]),
        vec!["m1.so-9"],
        "seul le morceau dont le parent est al-1"
    );
    assert_eq!(album["songCount"], 1);
}
