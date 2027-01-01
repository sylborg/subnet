//! `getUser` et `getScanStatus`, servis localement par la facade (appelés
//! par Ultrasonic au démarrage).
//!
//! alice est rattachée à m1, carol n'a pas de bibliothèque (fixture
//! `hub_homes` : m1 a 5 morceaux, m2 les mêmes + 2 de l'album `al-solo`).

use crate::common;

use common::{get_json_status, http_no_redirect, hub_homes, ALICE_KEY, CAROL_KEY};

/// Son propre compte : rôles de lecture pour tous, playlists et scrobble
/// seulement avec une bibliothèque de rattachement, jamais admin.
#[tokio::test]
async fn get_user_roles_selon_la_bibliotheque_de_rattachement() {
    let h = hub_homes("user-roles").await;
    let body = h.ok(ALICE_KEY, "getUser", "username=alice").await;
    let alice = &body["subsonic-response"]["user"];
    assert_eq!(alice["username"], "alice");
    assert_eq!(alice["streamRole"], true);
    assert_eq!(alice["downloadRole"], true);
    assert_eq!(alice["playlistRole"], true);
    assert_eq!(alice["scrobblingEnabled"], true);
    assert_eq!(alice["adminRole"], false);
    assert_eq!(alice["folder"], serde_json::json!([0]));

    let body = h.ok(CAROL_KEY, "getUser", "username=carol").await;
    let carol = &body["subsonic-response"]["user"];
    assert_eq!(carol["streamRole"], true);
    assert_eq!(carol["playlistRole"], false);
    assert_eq!(carol["scrobblingEnabled"], false);
}

/// Compte d'un autre utilisateur → code 50 ; `username` absent → code 10.
#[tokio::test]
async fn get_user_autre_compte_refuse_et_username_requis() {
    let h = hub_homes("user-refus").await;
    let http = http_no_redirect();
    let (status, body) = get_json_status(&http, &h.url(ALICE_KEY, "getUser", "username=bob")).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["subsonic-response"]["error"]["code"], 50);

    let (status, body) = get_json_status(&http, &h.url(ALICE_KEY, "getUser", "")).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["subsonic-response"]["error"]["code"], 10);
}

/// Index scanné : pas de scan en cours, `count` = morceaux indexés.
#[tokio::test]
async fn get_scan_status_reflete_l_index_du_hub() {
    let h = hub_homes("scan-status").await;
    let body = h.ok(ALICE_KEY, "getScanStatus", "").await;
    let status = &body["subsonic-response"]["scanStatus"];
    assert_eq!(status["scanning"], false, "{body}");
    assert_eq!(status["count"], 12);
}
