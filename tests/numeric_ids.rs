//! ADR 0007 : l'application Subsonic officielle (`c=android`) reçoit des ids
//! numériques et peut les renvoyer.

use crate::common;

use serde_json::Value;

use common::{get_json, http_no_redirect, rest};

fn android(hub: &str, endpoint: &str, query: &str) -> String {
    rest(hub, endpoint, query).replace("c=test", "c=android")
}

/// L'id est un nombre (la seule forme que l'application sait lire).
fn number(id: &Value) -> i64 {
    id.as_str()
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("id numérique attendu : {id}"))
}

#[tokio::test]
async fn ids_numeriques_stables_et_acceptes_en_retour() {
    let (hub, _state, _stubs) =
        common::hub_2_pure_stubs_scanned("SUBNET_NUM_A", "SUBNET_NUM_B", "numeric").await;
    let http = http_no_redirect();
    let directory = |id: i64| android(&hub, "getMusicDirectory", &format!("id={id}"));

    let url = android(&hub, "getIndexes", "");
    let body = get_json(&http, &url).await;
    let artist = number(&body["subsonic-response"]["indexes"]["index"][0]["artist"][0]["id"]);

    let body = get_json(&http, &directory(artist)).await;
    let album = &body["subsonic-response"]["directory"]["child"][0];
    assert_eq!(number(&album["parent"]), artist, "{body}");
    let (album, cover) = (number(&album["id"]), number(&album["coverArt"]));

    let body = get_json(&http, &directory(album)).await;
    let song = number(&body["subsonic-response"]["directory"]["child"][0]["id"]);

    for url in [
        android(&hub, "stream", &format!("id={song}")),
        android(&hub, "getCoverArt", &format!("id={cover}")),
    ] {
        let status = http.get(&url).send().await.unwrap().status();
        assert_eq!(status, 200, "{url}");
    }

    let body = get_json(&http, &url).await;
    let again = number(&body["subsonic-response"]["indexes"]["index"][0]["artist"][0]["id"]);
    assert_eq!(again, artist, "le numéro ne change pas");
}

#[tokio::test]
async fn les_autres_clients_gardent_les_ids_composes() {
    let (hub, _state, _stubs) =
        common::hub_2_pure_stubs_scanned("SUBNET_NUM_C", "SUBNET_NUM_D", "numeric-autres").await;

    let body = get_json(&http_no_redirect(), &rest(&hub, "getIndexes", "")).await;
    let id = &body["subsonic-response"]["indexes"]["index"][0]["artist"][0]["id"];
    assert!(id.as_str().unwrap().contains('.'), "{body}");
}
