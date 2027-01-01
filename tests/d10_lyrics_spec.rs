//! Tests dédiés de l'issue #71 ([D10] getLyrics non conforme à la spec :
//! extension `songLyrics` / `getLyricsBySongId`).
//!
//! Conformément à la spec OpenSubsonic :
//! - `getLyrics?artist=&title=` est un endpoint **Subsonic historique**
//!   (noyau 1.13+, aucune extension requise) — servi par la facade dès qu'un
//!   membre est sain ;
//! - `getLyricsBySongId?id=<id composé>` relève de l'extension
//!   **`songLyrics`** — servie seulement si un membre sain l'annonce
//!   (sinon 501/code 0 propre, invariant §4), l'id composé étant routé vers
//!   le membre propriétaire.
//!
//! Le stub OpenSubsonic annonce désormais `songLyrics` (versions [1, 2]) et
//! non `lyrics`.

use crate::common;

use subnet::registry::member::Transport;

use common::{
    get_json, get_json_status, http_no_redirect, manifest_member, pure_credential, rest, spawn_stub,
};

const ENV_OPEN: &str = "SUBNET_D10_TEST_OPEN_API_KEY";
const ENV_PUR: &str = "SUBNET_D10_TEST_PUR_PASSWORD";

/// Le stub OpenSubsonic annonce l'extension `songLyrics` (et plus `lyrics`).
#[tokio::test]
async fn stub_open_annonce_song_lyrics_pas_lyrics() {
    let (hub, _state, _o, _p) =
        common::hub_open_pur_scanned(ENV_OPEN, ENV_PUR, Transport::Relay, "d10-ext").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getOpenSubsonicExtensions", "")).await;
    let names: Vec<&str> = body["subsonic-response"]["openSubsonicExtensions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"songLyrics"), "{names:?}");
    assert!(!names.contains(&"lyrics"), "{names:?}");
}

/// `getLyricsBySongId?id=<id composé>` couverte : servie par le membre
/// propriétaire (qui annonce `songLyrics`), réponse structurée conforme
/// (`lyricsList.structuredLyrics`), aucun appel vers le membre pur.
#[tokio::test]
async fn get_lyrics_by_song_id_routable_vers_le_proprietaire_quand_couvert() {
    let (hub, _state, stub_open, stub_pur) =
        common::hub_open_pur_scanned(ENV_OPEN, ENV_PUR, Transport::Relay, "d10-id").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getLyricsBySongId", "id=open.so-1")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let sl = &body["subsonic-response"]["lyricsList"]["structuredLyrics"][0];
    assert_eq!(sl["displayTitle"], "Love Song");
    assert_eq!(sl["line"][0]["value"], "paroles de test du stub");
    assert!(stub_open
        .called_endpoints()
        .contains(&"getLyricsBySongId".to_string()));
    assert!(
        !stub_pur
            .called_endpoints()
            .contains(&"getLyricsBySongId".to_string()),
        "le membre pur (hors capacité songLyrics) n'est pas appelé"
    );
}

/// `getLyricsBySongId` non couverte (cluster 100% Subsonic pur) : 501/code 0
/// propre, aucun appel vers le membre.
#[tokio::test]
async fn get_lyrics_by_song_id_non_couverte_renvoie_501_propre() {
    let (url_pur, stub_pur) = spawn_stub(false).await;
    let members = vec![manifest_member("pur", &url_pur, pure_credential(ENV_PUR))];
    let (hub, _state) = common::hub_scanned(members, "d10-pur").await;
    let http = http_no_redirect();

    let (status, body) =
        get_json_status(&http, &rest(&hub, "getLyricsBySongId", "id=pur.so-1")).await;
    assert_eq!(status, 501);
    assert_eq!(body["subsonic-response"]["error"]["code"], 0);
    assert!(!stub_pur
        .called_endpoints()
        .contains(&"getLyricsBySongId".to_string()));
}

/// `getLyrics?artist=&title=` : endpoint Subsonic historique (noyau) — servi
/// même sur un cluster 100% Subsonic pur, sans extension requise.
#[tokio::test]
async fn get_lyrics_artist_title_noyau_servi_meme_cluster_pur() {
    let (url_pur, stub_pur) = spawn_stub(false).await;
    let members = vec![manifest_member("pur", &url_pur, pure_credential(ENV_PUR))];
    let (hub, _state) = common::hub_scanned(members, "d10-legacy").await;
    let http = http_no_redirect();

    let body = get_json(
        &http,
        &rest(&hub, "getLyrics", "artist=Artiste%20A&title=Love%20Song"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["lyrics"]["value"],
        "paroles de test du stub"
    );
    assert_eq!(body["subsonic-response"]["lyrics"]["title"], "Love Song");
    assert!(stub_pur
        .called_endpoints()
        .contains(&"getLyrics".to_string()));
}
