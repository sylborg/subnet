//! Tests dédiés de l'issue #16 ([D4] Pochettes et métadonnées) :
//! - `getCoverArt` routé via le **routeur de flux** vers le membre retenu
//!   (relais via le Hub en v1, issue #58 — aucune 302 signée) — le membre
//!   retenu est l'occurrence représentative du groupe (index), avec bascule
//!   si le membre propriétaire est down, et repli sur le propriétaire si
//!   l'id est hors index ;
//! - `getLyricsBySongId` (extension OpenSubsonic `songLyrics`, issue #71 /
//!   D10) servie **seulement si un membre sain l'annonce** — sinon 501/code
//!   0 propre et aucun appel vers les membres.

use crate::common;

use std::sync::atomic::Ordering;

use subnet::registry::member::Transport;

use common::{
    get_json, get_json_status, http_no_redirect, hub_fresh, hub_scanned, manifest_member,
    manifest_member_transport, pure_credential, rest,
};

const ENV_OPEN: &str = "SUBNET_D4_TEST_OPEN_API_KEY";
const ENV_PUR: &str = "SUBNET_D4_TEST_PUR_PASSWORD";

/// `getCoverArt` : en v1 **relais uniquement** via le Hub (issue #58 /
/// SEC-N5) — aucune 302, le Hub renvoie le PNG du membre retenu
/// (occurrence représentative du groupe).
#[tokio::test]
async fn get_cover_art_relaye_par_le_hub_pas_de_302() {
    let (hub, _state, _stub_open, _stub_pur) =
        common::hub_open_pur_scanned(ENV_OPEN, ENV_PUR, Transport::Relay, "d4").await;
    let http = http_no_redirect();

    let resp = http
        .get(rest(&hub, "getCoverArt", "id=open.al-1&size=300"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "relais (v1) : pas de 302 (issue #58)");
    assert!(resp.headers().get("location").is_none());
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    let bytes = resp.bytes().await.unwrap();
    assert!(
        bytes.starts_with(b"\x89PNG"),
        "cover PNG relayée par le Hub"
    );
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

/// Id hors index (pas de scan) : repli sur le membre propriétaire (relais).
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
        200,
        "hors index : repli propriétaire, relais (v1, pas de 302)"
    );
    assert!(resp.headers().get("location").is_none());
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
}

/// Un membre sans pochette sert son image par défaut en 200 : le stub renvoie
/// les mêmes octets pour tout id. Une fois trois ids distincts vus avec ces
/// octets, le Hub répond 404 (le client affiche alors artiste et album), y
/// compris pour les deux premiers, déjà servis.
#[tokio::test]
async fn get_cover_art_image_par_defaut_du_membre_devient_un_404() {
    let (url_open, _stub) = common::spawn_stub(true).await;
    let members = vec![manifest_member(
        "open",
        &url_open,
        common::open_credential(ENV_OPEN),
    )];
    let (hub, _state) = hub_fresh(members, "d4-placeholder").await;
    let http = http_no_redirect();
    let status = |id: &'static str| {
        let http = http.clone();
        let url = rest(&hub, "getCoverArt", &format!("id=open.{id}"));
        async move { http.get(url).send().await.unwrap().status() }
    };

    assert_eq!(status("al-1").await, 200);
    assert_eq!(status("al-2").await, 200);
    assert_eq!(status("ar-1").await, 404, "troisième id, mêmes octets");
    assert_eq!(status("al-1").await, 404, "déjà servi, plus gardé");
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

/// Subsonic : les `coverArt` ne sont pas les ids. La facade publie ceux du
/// membre et les lui renvoie ; artiste, album et dossier d'un même album
/// partagent une image sans la faire passer pour l'image par défaut.
#[tokio::test]
async fn get_cover_art_suit_le_cover_art_annonce_par_le_membre() {
    let (url, stub) = common::spawn_stub(false).await;
    stub.opaque_cover_ids.store(true, Ordering::SeqCst);
    let members = vec![manifest_member("pur", &url, pure_credential(ENV_PUR))];
    let (hub, _state) = common::hub_scanned(members, "d4-cover-opaque").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getArtist", "id=pur.ar-1")).await;
    let artist = &body["subsonic-response"]["artist"];
    assert_eq!(artist["coverArt"], "pur.cv-ar-1");
    assert_eq!(artist["album"][0]["coverArt"], "pur.cv-al-1");
    let body = get_json(&http, &rest(&hub, "getAlbum", "id=pur.al-1")).await;
    let song = &body["subsonic-response"]["album"]["song"][0];
    assert_eq!(song["coverArt"], "pur.cv-dir-al-1");

    for cover in ["cv-ar-1", "cv-al-1", "cv-dir-al-1"] {
        let url = rest(&hub, "getCoverArt", &format!("id=pur.{cover}"));
        let resp = http.get(url).send().await.unwrap();
        assert_eq!(resp.status(), 200, "{cover}");
        assert_eq!(resp.headers()["content-type"], "image/png", "{cover}");
    }
}
