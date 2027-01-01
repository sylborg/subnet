//! Vidéos (`getVideos`, `getVideoInfo`, `getCaptions`, `download`) : lues en
//! direct chez les membres, IDs composés, flux relayé sans délai total.

use crate::common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use subnet::domain::LocalId;
use subnet::registry::manifest::Credential;
use subnet::registry::member::Member;
use subnet::stream::relay::Relay;

use common::{get_json, http_no_redirect, hub_fresh, rest, two_pure_stub_members};

#[tokio::test]
async fn get_videos_reunit_les_membres_en_ids_composes() {
    let (members, _stubs) = two_pure_stub_members("SUBNET_VID1_A", "SUBNET_VID1_B").await;
    let (hub, _state) = hub_fresh(members, "videos-liste").await;

    let body = get_json(&http_no_redirect(), &rest(&hub, "getVideos", "")).await;

    let videos = &body["subsonic-response"]["videos"]["video"];
    assert_eq!(videos[0]["id"], "m1.vid-1");
    assert_eq!(videos[1]["id"], "m2.vid-1");
    assert_eq!(videos[0]["parent"], "m1.dir-1");
    assert_eq!(videos[0]["coverArt"], "m1.vid-1");
}

#[tokio::test]
async fn get_videos_saute_un_membre_en_erreur() {
    let (members, stubs) = two_pure_stub_members("SUBNET_VID2_A", "SUBNET_VID2_B").await;
    let (hub, _state) = hub_fresh(members, "videos-erreur").await;
    stubs[0].fail_first_n.store(1, Ordering::SeqCst);

    let body = get_json(&http_no_redirect(), &rest(&hub, "getVideos", "")).await;

    let videos = body["subsonic-response"]["videos"]["video"]
        .as_array()
        .unwrap();
    assert_eq!(videos.len(), 1);
    assert_eq!(videos[0]["id"], "m2.vid-1");
}

#[tokio::test]
async fn get_video_info_et_captions_vont_au_proprietaire() {
    let (members, stubs) = two_pure_stub_members("SUBNET_VID3_A", "SUBNET_VID3_B").await;
    let (hub, _state) = hub_fresh(members, "videos-info").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getVideoInfo", "id=m2.vid-1")).await;
    let captions = http
        .get(rest(&hub, "getCaptions", "id=m2.vid-1&format=vtt"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();

    assert_eq!(body["subsonic-response"]["videoInfo"]["id"], "m2.vid-1");
    assert_eq!(captions, "WEBVTT\n");
    assert!(!stubs[0]
        .called_endpoints()
        .contains(&"getCaptions".to_string()));
    let (_, params) = stubs[1]
        .received()
        .into_iter()
        .find(|(ep, _)| ep == "getCaptions")
        .unwrap();
    assert_eq!(params["id"], "vid-1");
    assert_eq!(params["format"], "vtt");
}

#[tokio::test]
async fn download_demande_le_fichier_d_origine() {
    let (members, stubs) = two_pure_stub_members("SUBNET_VID4_A", "SUBNET_VID4_B").await;
    let (hub, _state) = hub_fresh(members, "videos-download").await;

    let resp = http_no_redirect()
        .get(rest(&hub, "download", "id=m1.vid-1&maxBitRate=128"))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let (_, params) = stubs[0]
        .received()
        .into_iter()
        .find(|(ep, _)| ep == "stream")
        .unwrap();
    assert_eq!(params["format"], "raw");
    assert!(!params.contains_key("maxBitRate"));
}

/// Un film dure plus que le délai des requêtes ordinaires.
#[tokio::test]
async fn un_flux_plus_long_que_le_delai_de_requete_n_est_pas_coupe() {
    let (members, stubs) = two_pure_stub_members("SUBNET_VID5_A", "SUBNET_VID5_B").await;
    stubs[0].body_delay_ms.store(150, Ordering::SeqCst);
    let member = Member::from_manifest(
        &members[0],
        &Credential::Password(common::STUB_PASSWORD.into()),
        Duration::from_millis(50),
    );

    let resp = Relay::new()
        .fetch(&member, &LocalId("vid-1".into()), None, &[])
        .await
        .unwrap();
    let body = resp.bytes().await.unwrap();

    assert_eq!(&body[..], b"SUBSONIC-STUB-AUDIO-vid-1");
}
