//! Tests dédiés de l'issue #49 ([D6] Fan-out : tolérance aux pannes
//! partielles + appels parallèles).
//!
//! Depuis la bascule des agrégats sur l'index global (#14/#15, ADR 0003
//! option 1), `search3`/`getArtists`/`getAlbumList*` ne contactent plus les
//! membres à la requête : un membre en panne ne fait donc plus tomber la
//! requête (invariant §4) et il n'y a plus de boucle d'appels séquentiels à
//! paralléliser (latence des agrégats = latence de l'index). Le seul
//! acheminement vers un membre restant est `getLyricsBySongId` : il tente les
//! membres couvrant `songLyrics` un par un (propriétaire d'abord) et saute ceux
//! qui répondent en erreur.
//!
//! Critères couverts :
//! - membre down pendant search3/getArtists/getAlbumList* → réponse `ok`,
//!   aucun appel ne lui est adressé ;
//! - membre en 500 pendant getLyricsBySongId → repli sur un autre membre couvrant,
//!   réponse `ok` ;
//! - tous les membres couvrant en panne → erreur propre (JSON Subsonic
//!   `failed`), jamais de panique ni de 500 HTML.

use crate::common;

use std::sync::atomic::Ordering;

use common::{
    get_json, get_json_status, http_no_redirect, hub_scanned, manifest_member, open_credential,
    rest, spawn_stub,
};

const ENV_A: &str = "SUBNET_D6_TEST_A_PASSWORD";
const ENV_B: &str = "SUBNET_D6_TEST_B_PASSWORD";
const ENV_O1: &str = "SUBNET_D6_TEST_O1_API_KEY";
const ENV_O2: &str = "SUBNET_D6_TEST_O2_API_KEY";

/// Extrait récursivement tous les champs `id`/`parent`/`albumId`/`artistId`/
/// `coverArt` d'une réponse : assert qu'ils sont tous composés.
fn assert_tous_les_ids_sont_composes(v: &serde_json::Value, chemin: &str) {
    match v {
        serde_json::Value::Object(map) => {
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
        serde_json::Value::Array(arr) => {
            for (i, item) in arr.iter().enumerate() {
                assert_tous_les_ids_sont_composes(item, &format!("{chemin}[{i}]"));
            }
        }
        _ => {}
    }
}

/// Membre down (ping KO) : les agrégats (search3, getArtists, getAlbumList2)
/// répondent `ok` depuis l'index global et aucun appel n'est adressé au
/// membre down (invariant §4 : son absence réduit la requête, ne la fait pas
/// tomber).
#[tokio::test]
async fn agregats_ok_depuis_l_index_quand_un_membre_est_down() {
    let (members, stubs) = common::two_pure_stub_members(ENV_A, ENV_B).await;
    let (hub, state) = hub_scanned(members, "d6-down").await;
    let http = http_no_redirect();
    let stub_m2 = &stubs[1];

    // `m2` tombe.
    stub_m2.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let calls_m2_avant = stub_m2.called_endpoints().len();

    for (endpoint, query) in [
        ("search3", "query=love"),
        ("getArtists", ""),
        ("getAlbumList2", "type=alphabeticalByName"),
    ] {
        let body = get_json(&http, &rest(&hub, endpoint, query)).await;
        assert_eq!(
            body["subsonic-response"]["status"], "ok",
            "{endpoint} avec m2 down"
        );
        assert_tous_les_ids_sont_composes(&body, "$");
    }

    // search3 renvoie du contenu (servi depuis l'index, pas depuis m2).
    let body = get_json(&http, &rest(&hub, "search3", "query=love")).await;
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap();
    assert!(
        !songs.is_empty(),
        "search3 répond depuis l'index : {songs:?}"
    );

    // Aucun appel adressé au membre down par les requêtes.
    assert_eq!(
        stub_m2.called_endpoints().len(),
        calls_m2_avant,
        "membre down esquivé : aucun appel ne lui est adressé"
    );
}

/// Membre en 500 pendant `getLyricsBySongId` : repli sur l'autre membre sain couvrant
/// `songLyrics` → réponse `ok` (le membre en panne est exclu, la requête ne
/// tombe pas).
#[tokio::test]
async fn get_lyrics_repli_sur_l_autre_membre_couvrant_si_500() {
    let (url_o1, stub_o1) = spawn_stub(true).await;
    let (url_o2, stub_o2) = spawn_stub(true).await;
    let members = vec![
        manifest_member("o1", &url_o1, open_credential(ENV_O1)),
        manifest_member("o2", &url_o2, open_credential(ENV_O2)),
    ];
    let (hub, _state) = hub_scanned(members, "d6-lyrics-500").await;
    let http = http_no_redirect();

    // Le prochain appel vers o1 (le propriétaire de l'id) recevra un 504.
    stub_o1.fail_first_n.store(1, Ordering::SeqCst);

    let body = get_json(&http, &rest(&hub, "getLyricsBySongId", "id=o1.so-1")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok", "repli sur o2");
    assert!(stub_o1
        .called_endpoints()
        .contains(&"getLyricsBySongId".to_string()));
    assert!(stub_o2
        .called_endpoints()
        .contains(&"getLyricsBySongId".to_string()));
}

/// Tous les membres couvrant `songLyrics` en panne → erreur propre (HTTP 502,
/// JSON Subsonic `failed`), pas de panique ni de réponse non-JSON.
#[tokio::test]
async fn get_lyrics_tous_membres_couvrant_en_panne_erreur_propre() {
    let (url_o1, stub_o1) = spawn_stub(true).await;
    let (url_o2, stub_o2) = spawn_stub(true).await;
    let members = vec![
        manifest_member("o1", &url_o1, open_credential(ENV_O1)),
        manifest_member("o2", &url_o2, open_credential(ENV_O2)),
    ];
    let (hub, _state) = hub_scanned(members, "d6-lyrics-ko").await;
    let http = http_no_redirect();

    // Les deux membres couvrant répondent 504 à leur prochain appel.
    stub_o1.fail_first_n.store(1, Ordering::SeqCst);
    stub_o2.fail_first_n.store(1, Ordering::SeqCst);

    let (status, body) =
        get_json_status(&http, &rest(&hub, "getLyricsBySongId", "id=o1.so-1")).await;
    assert_eq!(status, 502);
    assert_eq!(body["subsonic-response"]["status"], "failed");
}
