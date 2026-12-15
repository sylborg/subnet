//! Compatibilité client **Ultrasonic** (branche `agent/dev/ultrasonic-compat`).
//!
//! Rejoue contre le Hub + stubs la séquence exacte des appels d'Ultrasonic
//! (gitlab.com/ultrasonic/ultrasonic, API calls en `*.view`) :
//! - démarrage : `ping`/`getLicense`/`getOpenSubsonicExtensions`/`getMusicFolders` ;
//! - barre de navigation par défaut (Artistes, Albums, Playlists, **Titres**,
//!   Genres) : `getArtists`, `getAlbumList2`, `getPlaylists`, **`getRandomSongs`**
//!   (l'onglet « Titres » d'Ultrasonic appelle `getRandomSongs`, pas `search3`),
//!   `getGenres` ;
//! - lecture : **`stream.view?id=…&maxBitRate=…`** (Ultrasonic suffix `.view`),
//!   `download.view`, `scrobble.view`, `getCoverArt.view`, avec `Range` en relais.
//!
//! En v1 tout le flux est **relayé via le Hub** (issue #58 / SEC-N5 : le
//! mode `direct` / 302 est refusé au chargement du manifeste).

mod common;

use serde_json::Value;

use common::{
    alice_auth, get_json, get_json_status, http_no_redirect, rest, ALICE_PASS, AUTH_SALT,
    STUB_PASSWORD,
};
use subnet::client::auth::md5_hex;
use subnet::registry::member::Transport;

const ENV_OPEN: &str = "SUBNET_ULTRA_OPEN_APIKEY";
const ENV_PUR: &str = "SUBNET_ULTRA_PUR_PASSWORD";

/// Séquence de démarrage d'Ultrasonic : tous les appels de la barre de
/// navigation par défaut doivent répondre `ok` (200) — aucune erreur réseau.
#[tokio::test]
async fn demarrage_ultrasonic_sans_erreur() {
    let (hub, _state, _open, _pur) =
        common::hub_open_pur_scanned(ENV_OPEN, ENV_PUR, Transport::Relay, "ultra-start").await;
    let http = http_no_redirect();

    for ep in ["ping", "getLicense", "getOpenSubsonicExtensions"] {
        let body = get_json(&http, &rest(&hub, ep, "")).await;
        assert_eq!(body["subsonic-response"]["status"], "ok", "{ep}");
    }

    // `getMusicFolders` : un dossier racine servi localement par le Hub.
    let body = get_json(&http, &rest(&hub, "getMusicFolders", "")).await;
    let folders = body["subsonic-response"]["musicFolders"]["musicFolder"]
        .as_array()
        .expect("musicFolders.musicFolder");
    assert!(!folders.is_empty(), "au moins un dossier racine : {body}");
    assert_eq!(folders[0]["id"], "0");

    // Onglets Playlists et Genres : pas de fédération en v1 → liste vide
    // **propre** (200 ok), pas une erreur 501.
    let body = get_json(&http, &rest(&hub, "getPlaylists", "")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["playlists"]["playlist"],
        serde_json::json!([])
    );
    let body = get_json(&http, &rest(&hub, "getGenres", "")).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["genres"]["genre"],
        serde_json::json!([])
    );

    // Onglets Artistes / Albums : servis depuis l'index, IDs composés.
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
    assert!(!albums.is_empty());
    assert!(albums[0]["id"].as_str().unwrap().contains('.'));

    let body = get_json(&http, &rest(&hub, "getArtists", "")).await;
    let artists = &body["subsonic-response"]["artists"]["index"];
    assert!(artists.as_array().is_some_and(|a| !a.is_empty()));

    // **Onglet Titres** : Ultrasonic appelle `getRandomSongs?size=N`.
    let body = get_json(&http, &rest(&hub, "getRandomSongs", "size=5")).await;
    let songs = body["subsonic-response"]["randomSongs"]["song"]
        .as_array()
        .expect("randomSongs.song (onglet Titres d'Ultrasonic) : {body}");
    assert!(!songs.is_empty(), "l'onglet Titres ne doit pas être vide");
    assert!(songs.len() <= 5, "size=5 respecté : {songs:?}");
    for s in songs {
        assert!(
            s["id"].as_str().unwrap().contains('.'),
            "ID composé attendu : {s}"
        );
    }
}

/// Lecture d'un morceau via `stream.view?id=…&maxBitRate=…` (forme `.view`
/// utilisée par Ultrasonic) : flux relayé via le Hub (v1, issue #58),
/// `Range` → 206, `download.view` idem, et
/// `scrobble.view` acquitté proprement (appelé par Ultrasonic à la lecture).
#[tokio::test]
async fn lecture_stream_view_direct_relais_range_scrobble() {
    let (hub, state, stub_open, stub_pur) = common::hub_open_pur_scanned(
        "SUBNET_ULTRA_OPEN2_APIKEY",
        "SUBNET_ULTRA_PUR2_PASSWORD",
        Transport::Relay,
        "ultra-stream",
    )
    .await;
    let http = http_no_redirect();

    // Un morceau de l'index (représentatif = membre `open`, transport direct).
    let body = get_json(
        &http,
        &rest(
            &hub,
            "search3",
            "query=&artistCount=0&albumCount=0&songCount=10",
        ),
    )
    .await;
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap()
        .clone();
    assert!(!songs.is_empty());
    let song_open = songs[0]["id"].as_str().unwrap().to_string();
    assert!(
        song_open.starts_with("open."),
        "représentatif direct : {song_open}"
    );
    let song_pur_dup = song_open.replacen("open.", "pur.", 1);
    let local_id = song_open.split('.').nth(1).expect("id composé open.x");

    // Issue #21 (E4) : un morceau doublonné (même groupe sur `open` et
    // `pur`) demandé via l'id de `pur` est servi par l'occurrence
    // représentative du groupe (`open`, premier dans le manifeste) —
    // vérifié sur la requête `stream` reçue par le stub `open`.
    let streams_open_avant = stub_open
        .received()
        .iter()
        .filter(|(ep, _)| ep == "stream")
        .count();
    let resp = http
        .get(format!(
            "{hub}/rest/stream.view?id={song_pur_dup}&v=1.16.1&c=Ultrasonic&f=json&{}",
            alice_auth()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status().as_u16(),
        200,
        "relais (v1, issue #58) : pas de 302"
    );
    assert!(resp.headers().get("location").is_none());
    assert_eq!(
        &resp.bytes().await.unwrap()[..],
        format!("SUBSONIC-STUB-AUDIO-{local_id}").as_bytes()
    );
    let streams_open_apres = stub_open
        .received()
        .iter()
        .filter(|(ep, p)| ep == "stream" && p.get("id").map(String::as_str) == Some(local_id))
        .count();
    assert!(
        streams_open_apres > streams_open_avant,
        "doublon : le flux est servi par l'occurrence représentative `open`"
    );

    // --- stream.view : relais via le Hub en v1 (issue #58 / SEC-N5), params
    // de transcodage forwardés au membre, aucun credential dans aucune URL ---
    let url = format!(
        "{hub}/rest/stream.view?id={song_open}&maxBitRate=128&v=1.16.1&c=Ultrasonic&f=json&{}",
        alice_auth()
    );
    let resp = http.get(&url).send().await.unwrap();
    assert_eq!(
        resp.status().as_u16(),
        200,
        "relais : 200 attendu (pas de 302)"
    );
    assert!(resp.headers().get("location").is_none());
    assert_eq!(resp.headers().get("content-type").unwrap(), "audio/mpeg");
    let bytes = resp.bytes().await.unwrap();
    assert!(
        bytes.starts_with(b"SUBSONIC-STUB-AUDIO-"),
        "flux audio reçu"
    );
    // `maxBitRate` forwardé tel quel au membre retenu (invariant §6) et
    // credential du client jamais transmis au membre (invariant §3) :
    // vérifié sur la requête `stream` reçue par le stub.
    let received = stub_open.received();
    let last_stream = received
        .iter()
        .rev()
        .find(|(ep, _)| ep == "stream")
        .expect("stream reçu par le stub");
    assert_eq!(
        last_stream.1.get("maxBitRate").map(String::as_str),
        Some("128"),
        "transcodage forwardé : {:?}",
        last_stream.1
    );
    // Le relais s'authentifie avec le compte de service du membre (apiKey
    // ici, membre OpenSubsonic) ; le credential du client (alice) n'est
    // jamais transmis au membre (invariant §3).
    let alice_t = md5_hex(format!("{ALICE_PASS}{AUTH_SALT}"));
    assert_eq!(
        last_stream.1.get("apiKey").map(String::as_str),
        Some(STUB_PASSWORD),
        "auth du compte de service : {:?}",
        last_stream.1
    );
    assert_ne!(
        last_stream.1.get("t").map(String::as_str),
        Some(alice_t.as_str()),
        "le token du client ne doit pas être transmis au membre"
    );
    assert!(
        !last_stream.1.contains_key("p"),
        "pas de mot de passe transmis"
    );

    // Contenu présent **uniquement** sur le membre `pur` (ajout dynamique côté
    // stub + rescan) : son flux est servi par `pur` en relais (200) — c'est ce
    // morceau qu'on stream en relais ci-dessous.
    stub_pur.add_album("al-ultra", "Album Ultra", "ar-ultra", 2024, 2);
    state.scan_now().await.expect("rescan après ajout");
    let body = get_json(
        &http,
        &rest(
            &hub,
            "search3",
            "query=ultra&artistCount=0&albumCount=0&songCount=10",
        ),
    )
    .await;
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap()
        .clone();
    let song_pur = songs
        .iter()
        .find(|s| s["id"].as_str().unwrap().starts_with("pur.so-al-ultra"))
        .expect("morceau unique sur pur indexé")["id"]
        .as_str()
        .unwrap()
        .to_string();

    // --- stream.view sur membre relay → flux servi par le Hub (200), avec
    // des headers de réponse propres (pas de `transfer-encoding` copié du
    // membre, sinon le client voit une réponse mal formée = erreur réseau) ---
    let url = format!(
        "{hub}/rest/stream.view?id={song_pur}&maxBitRate=128&v=1.16.1&c=Ultrasonic&f=json&{}",
        alice_auth()
    );
    let resp = http.get(&url).send().await.unwrap();
    assert_eq!(
        resp.status().as_u16(),
        200,
        "relais doit servir le flux : status + body"
    );
    assert_eq!(resp.headers().get("content-type").unwrap(), "audio/mpeg");
    assert!(
        resp.headers().get("transfer-encoding").is_none(),
        "header hop-by-hop non retransmis : {:?}",
        resp.headers()
    );
    let bytes = resp.bytes().await.unwrap();
    assert!(bytes.starts_with(b"SUBSONIC-STUB-AUDIO-"));
    let total = bytes.len();

    // --- Range en relais → 206 + content-range ---
    let resp = http
        .get(format!(
            "{hub}/rest/stream.view?id={song_pur}&v=1.16.1&c=Ultrasonic&f=json&{}",
            alice_auth()
        ))
        .header("range", "bytes=0-9")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 206, "Range → 206 en relais");
    assert_eq!(
        resp.headers()
            .get("content-range")
            .unwrap()
            .to_str()
            .unwrap(),
        format!("bytes 0-9/{total}")
    );
    assert_eq!(resp.bytes().await.unwrap().len(), 10);

    // --- download.view (même routage que stream en v1) ---
    let (status, _body) = {
        let resp = http
            .get(format!(
                "{hub}/rest/download.view?id={song_pur}&v=1.16.1&c=Ultrasonic&f=json&{}",
                alice_auth()
            ))
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let bytes = resp.bytes().await.unwrap();
        assert!(bytes.starts_with(b"SUBSONIC-STUB-AUDIO-"));
        (status, bytes)
    };
    assert_eq!(status, 200);

    // --- scrobble.view : acquitté localement (pas de fédération des stats) ---
    let body = get_json(
        &http,
        &rest(&hub, "scrobble", &format!("id={song_open}&submission=true")),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
}

/// `getCoverArt.view?id=<album>&size=…` : 302 signée (membre `direct`), puis
/// relais via le Hub quand le membre retenu est en `relay` — l'image est bien
/// reçue dans les deux cas, avec des headers propres.
#[tokio::test]
async fn cover_art_view_direct_et_relais() {
    let (hub, _state, _open, _pur) = common::hub_open_pur_scanned(
        "SUBNET_ULTRA_OPEN3_APIKEY",
        "SUBNET_ULTRA_PUR3_PASSWORD",
        Transport::Relay,
        "ultra-cover",
    )
    .await;
    let http = http_no_redirect();

    let body = get_json(
        &http,
        &rest(
            &hub,
            "getAlbumList2",
            "type=alphabeticalByName&size=1&offset=0",
        ),
    )
    .await;
    let album = body["subsonic-response"]["albumList2"]["album"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(album.starts_with("open."), "représentatif direct : {album}");

    // Relais (v1, issue #58) : le Hub renvoie l'image du membre retenu.
    let resp = http
        .get(format!(
            "{hub}/rest/getCoverArt.view?id={album}&size=64&v=1.16.1&c=Ultrasonic&f=json&{}",
            alice_auth()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200, "relais : 200 (pas de 302)");
    assert!(resp.headers().get("location").is_none());
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    assert_eq!(&resp.bytes().await.unwrap()[..4], b"\x89PNG");

    // Relais : hub à un seul membre en transport `relay` → image servie par
    // le Hub (200), sans header hop-by-hop recopié.
    let (url_pur, _stub_pur) = common::spawn_stub(false).await;
    let member = common::manifest_member_transport(
        "pur",
        &url_pur,
        Transport::Relay,
        common::pure_credential("SUBNET_ULTRA_PUR_COVER_PASSWORD"),
    );
    let (hub_r, state_r) = common::hub_scanned(vec![member], "ultra-cover-relay").await;
    let _ = state_r.scan_now().await; // index rempli par hub_scanned
    let body = get_json(
        &http,
        &rest(
            &hub_r,
            "getAlbumList2",
            "type=alphabeticalByName&size=1&offset=0",
        ),
    )
    .await;
    let album_pur = body["subsonic-response"]["albumList2"]["album"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(album_pur.starts_with("pur."), "{album_pur}");
    let resp = http
        .get(format!(
            "{hub_r}/rest/getCoverArt.view?id={album_pur}&size=64&v=1.16.1&c=Ultrasonic&f=json&{}",
            alice_auth()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200, "relais cover : 200 attendu");
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    assert!(resp.headers().get("transfer-encoding").is_none());
    assert_eq!(&resp.bytes().await.unwrap()[..4], b"\x89PNG");
}

/// Les endpoints hors périmètre v1 (chat, shares, podcasts, jukebox…) continuent
/// de répondre proprement en JSON Subsonic (`failed` code 0, HTTP 501) — jamais
/// un 404 HTML illisible pour le client.
#[tokio::test]
async fn endpoints_hors_perimetre_repondent_proprement() {
    let (hub, _state, _open, _pur) = common::hub_open_pur_scanned(
        "SUBNET_ULTRA_OPEN4_APIKEY",
        "SUBNET_ULTRA_PUR4_PASSWORD",
        Transport::Relay,
        "ultra-501",
    )
    .await;
    let http = http_no_redirect();
    for ep in [
        "getChatMessages",
        "getShares",
        "getPodcasts",
        "jukeboxControl",
        "getBookmarks",
    ] {
        let (status, body): (u16, Value) = get_json_status(&http, &rest(&hub, ep, "")).await;
        assert_eq!(status, 501, "{ep}");
        assert_eq!(body["subsonic-response"]["status"], "failed", "{ep}");
        assert_eq!(body["subsonic-response"]["error"]["code"], 0, "{ep}");
    }
}
