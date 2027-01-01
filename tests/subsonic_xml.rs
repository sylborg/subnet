//! Compatibilité avec les clients Subsonic historiques (application
//! officielle, DSub) : réponses XML par défaut, navigation par dossiers
//! (`getIndexes`, `getMusicDirectory`) et `search2`.

use crate::common;

use serde_json::Value;

use common::{alice_auth, get_json, http_no_redirect, rest};

/// GET sans `f=json` : (statut, Content-Type, corps).
async fn get_xml(url: &str) -> (u16, String, String) {
    let resp = http_no_redirect().get(url).send().await.unwrap();
    let status = resp.status().as_u16();
    let content_type = resp.headers()["content-type"].to_str().unwrap().to_string();
    (status, content_type, resp.text().await.unwrap())
}

#[tokio::test]
async fn sans_f_json_la_reponse_et_les_refus_sont_en_xml() {
    let (members, _stubs) = common::two_pure_stub_members("SUBNET_XML_E", "SUBNET_XML_F").await;
    let (hub, _state) = common::hub_fresh(members, "xml-ping").await;

    let url = format!("{hub}/rest/ping.view?v=1.13.0&c=android&{}", alice_auth());
    let (status, content_type, body) = get_xml(&url).await;
    assert_eq!(status, 200);
    assert!(content_type.starts_with("text/xml"), "{content_type}");
    assert!(body.contains(r#"status="ok""#), "{body}");

    let (status, _, body) = get_xml(&format!("{hub}/rest/ping.view")).await;
    assert_eq!(status, 401);
    assert!(body.contains(r#"<error code="40""#), "{body}");
}

#[tokio::test]
async fn un_client_sans_id3_descend_jusqu_aux_morceaux() {
    let (hub, _state, _stubs) =
        common::hub_2_pure_stubs_scanned("SUBNET_XML_A", "SUBNET_XML_B", "xml-dirs").await;
    let http = http_no_redirect();
    let directory = |id: &Value| {
        rest(
            &hub,
            "getMusicDirectory",
            &format!("id={}", id.as_str().unwrap()),
        )
    };

    let body = get_json(&http, &rest(&hub, "getIndexes", "")).await;
    let artist = &body["subsonic-response"]["indexes"]["index"][0]["artist"][0];

    let body = get_json(&http, &directory(&artist["id"])).await;
    let album = &body["subsonic-response"]["directory"]["child"][0];
    assert_eq!(album["isDir"], true, "{body}");
    assert_eq!(album["parent"], artist["id"], "{body}");

    let body = get_json(&http, &directory(&album["id"])).await;
    let song = &body["subsonic-response"]["directory"]["child"][0];
    assert_eq!(song["isDir"], false, "{body}");
    assert_eq!(song["parent"], album["id"], "{body}");
}

#[tokio::test]
async fn search2_et_album_list_exposent_des_dossiers_ouvrables() {
    let (hub, _state, _stubs) =
        common::hub_2_pure_stubs_scanned("SUBNET_XML_C", "SUBNET_XML_D", "xml-search2").await;
    let http = http_no_redirect();

    let url = rest(&hub, "getAlbumList", "type=alphabeticalByName");
    let body = get_json(&http, &url).await;
    let album = &body["subsonic-response"]["albumList"]["album"][0];
    assert_eq!(album["isDir"], true, "{body}");
    let title = album["title"].as_str().expect("title");

    let query = format!("query={}", title.replace(' ', "+"));
    let body = get_json(&http, &rest(&hub, "search2", &query)).await;
    let found = &body["subsonic-response"]["searchResult2"]["album"][0];
    assert_eq!(found["id"], album["id"], "{body}");
}

/// L'application officielle ajoute `*` à la saisie en cours.
#[tokio::test]
async fn un_joker_final_ne_vide_pas_la_recherche() {
    let (hub, _state, _stubs) =
        common::hub_2_pure_stubs_scanned("SUBNET_XML_G", "SUBNET_XML_H", "xml-joker").await;
    let http = http_no_redirect();
    let url = rest(&hub, "getAlbumList", "type=alphabeticalByName");
    let body = get_json(&http, &url).await;
    let album = &body["subsonic-response"]["albumList"]["album"][0];
    let start: String = album["title"].as_str().unwrap().chars().take(4).collect();

    let query = format!("query={}*", start.replace(' ', "+"));
    let body = get_json(&http, &rest(&hub, "search2", &query)).await;
    let found = body["subsonic-response"]["searchResult2"]["album"]
        .as_array()
        .expect("albums");
    assert!(found.iter().any(|a| a["id"] == album["id"]), "{body}");
}
