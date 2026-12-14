//! Tests dédiés de l'issue #16 ([D4] Pochettes et métadonnées) :
//! - `getCoverArt` routé via le **routeur de flux** vers le membre retenu
//!   (302 signée si `direct`, relais via le Hub si `relay`) — le membre
//!   retenu est l'occurrence représentative du groupe (index), avec bascule
//!   si le membre propriétaire est down, et repli sur le propriétaire si
//!   l'id est hors index ;
//! - `getLyricsBySongId` (extension OpenSubsonic `songLyrics`, issue #71 /
//!   D10) servie **seulement si un membre sain l'annonce** — sinon 501/code
//!   0 propre et aucun appel vers les membres.

mod common;

use std::sync::atomic::Ordering;

use subnet::registry::member::Transport;

use common::{
    get_json, get_json_status, http_no_redirect, hub_fresh, hub_scanned, manifest_member,
    manifest_member_transport, pure_credential, rest,
};

const ENV_OPEN: &str = "SUBNET_D4_TEST_OPEN_API_KEY";
const ENV_PUR: &str = "SUBNET_D4_TEST_PUR_PASSWORD";

/// `getCoverArt` sur un membre `direct` : 302 signée vers le membre retenu
/// (occurrence représentative), le client suit et obtient le PNG.
#[tokio::test]
async fn get_cover_art_membre_direct_renvoie_302_signee_puis_le_png() {
    let (hub, _state, _stub_open, _stub_pur) =
        common::hub_open_pur_scanned(ENV_OPEN, ENV_PUR, Transport::Relay, "d4").await;
    let http = http_no_redirect();

    let resp = http
        .get(rest(&hub, "getCoverArt", "id=open.al-1&size=300"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 307, "302 signée vers le membre direct");
    let location = resp
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(location.contains("/rest/getCoverArt"), "{location}");
    assert!(
        location.contains("id=al-1"),
        "id local transmis: {location}"
    );
    assert!(location.contains("size=300"), "size transmis: {location}");
    assert!(
        location.contains("subnetToken="),
        "jeton HMAC embarqué: {location}"
    );

    // Le client suit la 302 : le stub authentifie le compte de service et
    // renvoie le PNG.
    let resp = http.get(&location).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    let bytes = resp.bytes().await.unwrap();
    assert!(bytes.starts_with(b"\x89PNG"), "cover PNG renvoyée");
}

/// `getCoverArt` sur un membre `relay` (seul membre du cluster) : le Hub
/// relaye la pochette (200 binaire, pas de 302).
#[tokio::test]
async fn get_cover_art_membre_relay_est_relaye_par_le_hub() {
    let (url_pur, _stub_pur) = common::spawn_stub(false).await;
    let members = vec![manifest_member_transport(
        "pur",
        &url_pur,
        Transport::Relay,
        pure_credential(ENV_PUR),
    )];
    let (hub, _state) = hub_scanned(members, "d4-relay").await;
    let http = http_no_redirect();

    let resp = http
        .get(rest(&hub, "getCoverArt", "id=pur.al-2"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        200,
        "relais : la pochette est servie par le Hub"
    );
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    let bytes = resp.bytes().await.unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
}

/// Bascule : le membre propriétaire de la pochette tombe (`down`) →
/// `getCoverArt` bascule sur l'occurrence représentative restante (l'autre
/// membre), aucun appel au membre down.
#[tokio::test]
async fn get_cover_art_bascule_sur_lautre_membre_si_le_proprietaire_est_down() {
    let (hub, state, stub_open, _stub_pur) =
        common::hub_open_pur_scanned(ENV_OPEN, ENV_PUR, Transport::Relay, "d4").await;
    let http = http_no_redirect();

    // `open` tombe : la pochette al-1 (présente sur open et pur) bascule sur pur.
    stub_open.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let calls_open = stub_open.called_endpoints().len();

    let resp = http
        .get(rest(&hub, "getCoverArt", "id=open.al-1"))
        .send()
        .await
        .unwrap();
    // pur est en relay → le Hub relaye la pochette de pur.
    assert_eq!(resp.status(), 200, "bascule sur l'autre membre (relay)");
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    assert_eq!(
        stub_open.called_endpoints().len(),
        calls_open,
        "aucun appel au membre down"
    );
}

/// Id hors index (pas de scan) : repli sur le membre propriétaire → 302.
#[tokio::test]
async fn get_cover_art_hors_index_repli_sur_le_proprietaire() {
    let (url_open, _s1) = common::spawn_stub(true).await;
    let members = vec![manifest_member(
        "open",
        &url_open,
        common::open_credential(ENV_OPEN),
    )];
    // PAS de scan : l'index est vide.
    let (hub, _state) = hub_fresh(members, "d4-hors-index").await;
    let http = http_no_redirect();

    let resp = http
        .get(rest(&hub, "getCoverArt", "id=open.al-1"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        307,
        "hors index : repli propriétaire → 302 signée"
    );
    let location = resp
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(location.contains("/rest/getCoverArt") && location.contains("id=al-1"));
}

/// `getLyricsBySongId` couverte (membre `open` annonce `songLyrics`) : proxy
/// vers le membre qui l'annonce, réponse ok structurée (spec OpenSubsonic).
#[tokio::test]
async fn get_lyrics_by_song_id_servie_quand_un_membre_l_annonce() {
    let (hub, _state, _stub_open, _stub_pur) =
        common::hub_open_pur_scanned(ENV_OPEN, ENV_PUR, Transport::Relay, "d4").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getLyricsBySongId", "id=open.so-1")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let sl = &body["subsonic-response"]["lyricsList"]["structuredLyrics"][0];
    assert_eq!(sl["displayTitle"], "Love Song");
    assert_eq!(sl["displayArtist"], "Artiste A");
    assert_eq!(sl["line"][0]["value"], "paroles de test du stub");

    // Même un id porté par le membre pur est servi via le membre open
    // (premier membre sain qui annonce songLyrics).
    let body = get_json(&http, &rest(&hub, "getLyricsBySongId", "id=pur.so-4")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
}

/// `getLyricsBySongId` non couverte (cluster 100% Subsonic pur) :
/// 501/code 0 propre, et **aucun appel** vers le membre.
#[tokio::test]
async fn get_lyrics_by_song_id_non_couverte_renvoie_501_propre_sans_appel_membre() {
    let (url_pur, stub_pur) = common::spawn_stub(false).await;
    let members = vec![manifest_member("pur", &url_pur, pure_credential(ENV_PUR))];
    let (hub, _state) = hub_fresh(members, "d4-pur").await;
    let http = http_no_redirect();

    let (status, body) =
        get_json_status(&http, &rest(&hub, "getLyricsBySongId", "id=pur.so-1")).await;
    assert_eq!(status, 501, "non supporté → 501");
    assert_eq!(body["subsonic-response"]["status"], "failed");
    assert_eq!(body["subsonic-response"]["error"]["code"], 0);
    assert!(
        !stub_pur
            .called_endpoints()
            .contains(&"getLyricsBySongId".to_string()),
        "aucun appel getLyricsBySongId vers le membre: {:?}",
        stub_pur.called_endpoints()
    );
}
