//! Tests de la page artiste des clients (getArtistInfo2 / getTopSongs) :
//! ces endpoints sont du **noyau Subsonic 1.13+** (aucune extension
//! OpenSubsonic requise, comme `getLyrics` — issue #71 / D10), ils sont donc
//! acheminés vers les membres sains — y compris un membre Subsonic pur —
//! avec réécriture des IDs en IDs composés (invariant §1). Avant ce
//! correctif, la facade répondait 501 « endpoint non exposé » et la page
//! artiste des clients (Ultrasonic…) cassait.
//!
//! - `getArtistInfo2?id=<id composé>` : membre **propriétaire** de l'id
//!   d'abord (id réécrit en local à l'aller), puis les autres membres sains ;
//! - `getTopSongs?artist=<nom>&count=` : premier membre sain qui répond `ok`
//!   (paramètre = nom d'artiste, pas un id) ;
//! - aucun credential du client final n'est transmis au membre (invariant §3).

use crate::common;

use std::sync::atomic::Ordering;

use subnet::registry::member::Transport;

use common::{get_json, get_json_status, http_no_redirect, hub_open_pur_scanned, rest};

const ENV_OPEN: &str = "SUBNET_ARTINFO_OPEN_APIKEY";
const ENV_PUR: &str = "SUBNET_ARTINFO_PUR_PASSWORD";
const ENV_OPEN2: &str = "SUBNET_ARTINFO2_OPEN_APIKEY";
const ENV_PUR2: &str = "SUBNET_ARTINFO2_PUR_PASSWORD";
const ENV_OPEN3: &str = "SUBNET_ARTINFO3_OPEN_APIKEY";
const ENV_PUR3: &str = "SUBNET_ARTINFO3_PUR_PASSWORD";
const ENV_OPEN4: &str = "SUBNET_ARTINFO4_OPEN_APIKEY";
const ENV_PUR4: &str = "SUBNET_ARTINFO4_PUR_PASSWORD";
const ENV_OPEN5: &str = "SUBNET_ARTINFO5_OPEN_APIKEY";
const ENV_PUR5: &str = "SUBNET_ARTINFO5_PUR_PASSWORD";

/// `getArtistInfo2?id=<id composé>` : servi par le **membre propriétaire**
/// (id réécrit en local à l'aller), ids de la réponse recomposés, le membre
/// non propriétaire n'est pas appelé.
#[tokio::test]
async fn get_artist_info2_routed_vers_proprietaire_ids_composes() {
    let (hub, _state, stub_open, stub_pur) =
        hub_open_pur_scanned(ENV_OPEN, ENV_PUR, Transport::Relay, "artinfo-owner").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getArtistInfo2", "id=open.ar-1")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let info = &body["subsonic-response"]["artistInfo2"];
    assert!(info["biography"].as_str().unwrap().contains("Artiste A"));
    // Artistes similaires : ids recomposés avec la provenance du membre servi.
    assert_eq!(info["similarArtist"][0]["id"], "open.ar-2");

    // Appel reçu par le propriétaire avec l'id LOCAL (réécrit à l'aller).
    let rec = stub_open.received();
    let call = rec
        .iter()
        .find(|(ep, _)| ep == "getArtistInfo2")
        .expect("getArtistInfo2 reçu par le membre propriétaire open");
    assert_eq!(call.1.get("id").map(String::as_str), Some("ar-1"));
    // Credential du client jamais transmis au membre (invariant §3).
    assert_ne!(call.1.get("u").map(String::as_str), Some("alice"));
    assert!(!call.1.contains_key("p"));
    assert!(
        !stub_pur
            .called_endpoints()
            .contains(&"getArtistInfo2".to_string()),
        "le membre non propriétaire n'est pas appelé"
    );
}

/// `getArtistInfo2` fonctionne aussi avec un id du membre **Subsonic pur**
/// (aucune extension OpenSubsonic requise : noyau 1.13+, invariant §4).
#[tokio::test]
async fn get_artist_info2_sert_aussi_chez_membre_subsonic_pur() {
    let (hub, _state, _stub_open, stub_pur) =
        hub_open_pur_scanned(ENV_OPEN2, ENV_PUR2, Transport::Relay, "artinfo-pur").await;
    let http = http_no_redirect();

    let body = get_json(&http, &rest(&hub, "getArtistInfo2", "id=pur.ar-1")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["artistInfo2"]["similarArtist"][0]["id"],
        "pur.ar-2"
    );
    assert!(stub_pur
        .called_endpoints()
        .contains(&"getArtistInfo2".to_string()));
}

/// Artiste inconnu côté membre : le code Subsonic 70 du membre est propagé
/// (502 + code 70), pas une erreur générique.
#[tokio::test]
async fn get_artist_info2_artiste_inconnu_propage_code_70() {
    let (hub, _state, _o, _p) =
        hub_open_pur_scanned(ENV_OPEN3, ENV_PUR3, Transport::Relay, "artinfo-70").await;
    let http = http_no_redirect();

    let (status, body) =
        get_json_status(&http, &rest(&hub, "getArtistInfo2", "id=open.ar-999")).await;
    assert_eq!(status, 502);
    assert_eq!(body["subsonic-response"]["status"], "failed");
    assert_eq!(body["subsonic-response"]["error"]["code"], 70);
}

/// `getTopSongs?artist=<nom>&count=` : premier membre sain, `count`
/// respecté, ids des morceaux recomposés ; la forme sans `.view` marche aussi.
#[tokio::test]
async fn get_top_songs_sert_l_artiste_avec_ids_composes() {
    let (hub, _state, stub_open, stub_pur) =
        hub_open_pur_scanned(ENV_OPEN4, ENV_PUR4, Transport::Relay, "artinfo-topsongs").await;
    let http = http_no_redirect();

    let body = get_json(
        &http,
        &rest(&hub, "getTopSongs", "artist=Artiste A&count=2"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let songs = body["subsonic-response"]["topSongs"]["song"]
        .as_array()
        .expect("topSongs.song");
    assert_eq!(songs.len(), 2, "count=2 respecté : {songs:?}");
    for s in songs {
        assert_eq!(s["artist"], "Artiste A");
        assert!(
            s["id"].as_str().unwrap().contains('.'),
            "id composé attendu : {s}"
        );
        assert!(
            s["parent"].as_str().unwrap().contains('.'),
            "parent composé : {s}"
        );
    }

    // Exactement un membre a reçu l'appel, avec les paramètres forwardés
    // tels quels (et jamais le credential du client alice).
    let mut appels = Vec::new();
    for stub in [&stub_open, &stub_pur] {
        appels.extend(
            stub.received()
                .iter()
                .filter(|(ep, _)| ep == "getTopSongs")
                .cloned(),
        );
    }
    assert_eq!(appels.len(), 1, "un seul membre sert getTopSongs");
    assert_eq!(
        appels[0].1.get("artist").map(String::as_str),
        Some("Artiste A")
    );
    assert_eq!(appels[0].1.get("count").map(String::as_str), Some("2"));
    assert_ne!(appels[0].1.get("u").map(String::as_str), Some("alice"));
    assert!(!appels[0].1.contains_key("p"));

    // La forme sans `.view` est aussi servie.
    let body = get_json(
        &http,
        &format!(
            "{hub}/rest/getTopSongs?artist=Artiste%20B&count=1&v=1.16.1&c=test&f=json&{}",
            common::alice_auth()
        ),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["topSongs"]["song"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

/// `getTopSongs` sans paramètre `artist` : 400 + code Subsonic 10.
#[tokio::test]
async fn get_top_songs_sans_artist_400_code_10() {
    let (hub, _state, _o, _p) =
        hub_open_pur_scanned(ENV_OPEN5, ENV_PUR5, Transport::Relay, "artinfo-400").await;
    let http = http_no_redirect();

    let (status, body) = get_json_status(&http, &rest(&hub, "getTopSongs", "count=5")).await;
    assert_eq!(status, 400);
    assert_eq!(body["subsonic-response"]["error"]["code"], 10);
}

/// Aucun membre sain (ping KO partout) : 503 propre, aucun appel aux membres.
#[tokio::test]
async fn endpoints_artiste_sans_membre_sain_503_propre() {
    let (hub, state, stub_open, stub_pur) = hub_open_pur_scanned(
        "SUBNET_ARTINFO6_OPEN_APIKEY",
        "SUBNET_ARTINFO6_PUR_PASSWORD",
        Transport::Relay,
        "artinfo-503",
    )
    .await;
    stub_open.fail_ping.store(true, Ordering::SeqCst);
    stub_pur.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let http = http_no_redirect();

    for (ep, q) in [
        ("getArtistInfo2", "id=open.ar-1"),
        ("getTopSongs", "artist=Artiste A"),
    ] {
        let (status, body) = get_json_status(&http, &rest(&hub, ep, q)).await;
        assert_eq!(status, 503, "{ep}");
        assert_eq!(body["subsonic-response"]["status"], "failed", "{ep}");
    }
    assert!(!stub_open
        .called_endpoints()
        .contains(&"getTopSongs".to_string()));
    assert!(!stub_pur
        .called_endpoints()
        .contains(&"getArtistInfo2".to_string()));
}
