//! Stub Subsonic 1.13+ pur (fixture de test, issue #29 / A5).
//!
//! Imite un serveur **Subsonic legacy** : noyau 1.13+ uniquement, auth token
//! `u`/`s`/`t = md5(password+salt)` seule (pas d'`apiKey`), et **aucune**
//! extension OpenSubsonic (`getOpenSubsonicExtensions` → erreur code 0,
//! comme un vrai Subsonic pur qui ne connaît pas l'endpoint).
//!
//! - Utilisé par les tests d'intégration (`tests/a5_subsonic_member.rs`) pour
//!   valider le Hub sans dépendre du réseau domestique (critère CI de l'issue).
//! - Exposé comme binaire (`src/bin/subsonic_stub.rs`) pour valider le Hub
//!   depuis un vrai client (Feishin, DSub…) sans NAS.
//!
//! Le stub **enregistre chaque endpoint appelé** (`StubState::called`) :
//! permet de vérifier qu'aucun appel hors noyau 1.13+ n'est tenté vers un
//! membre sans extensions (critère d'acceptation A5).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

use crate::client::auth::md5_hex;

/// État partagé du stub : mot de passe du compte de service, endpoints appelés,
/// simulation de panne (`fail_ping`).
pub struct StubState {
    pub password: String,
    pub called: Mutex<Vec<String>>,
    pub fail_ping: AtomicBool,
    /// Mode OpenSubsonic : `getOpenSubsonicExtensions` répond une liste
    /// d'extensions et l'auth `apiKey` est acceptée (issue #6, B2).
    /// `false` = Subsonic pur : endpoint inconnu (erreur code 0), auth
    /// token legacy seule.
    pub open_subsonic: AtomicBool,
    /// Nombre de prochains appels qui recevront un 504 (simule un reverse
    /// proxy qui coupe, ou un NAS en plein rescan).
    pub fail_first_n: AtomicUsize,
    /// Latence artificielle ajoutée à chaque réponse (ms).
    pub latency_ms: AtomicU64,
}

impl StubState {
    pub fn new(password: &str) -> Self {
        Self {
            password: password.to_string(),
            called: Mutex::new(Vec::new()),
            fail_ping: AtomicBool::new(false),
            open_subsonic: AtomicBool::new(false),
            fail_first_n: AtomicUsize::new(0),
            latency_ms: AtomicU64::new(0),
        }
    }

    /// Liste des endpoints appelés (nom sans `.view`), dans l'ordre.
    pub fn called_endpoints(&self) -> Vec<String> {
        self.called.lock().expect("mutex called").clone()
    }

    fn record(&self, endpoint: &str) {
        self.called
            .lock()
            .expect("mutex called")
            .push(endpoint.to_string());
    }

    /// Auth token legacy : `t == md5(password + s)`. Un Subsonic pur ne
    /// connaît pas `apiKey` : sans `u`/`s`/`t` valides → code 40.
    /// En mode OpenSubsonic, `apiKey` == mot de passe du compte de service
    /// est aussi accepté (extension `apiKeyAuthentication`).
    fn auth_ok(&self, params: &HashMap<String, String>) -> bool {
        if self.open_subsonic.load(Ordering::SeqCst) {
            if let Some(k) = params.get("apiKey") {
                if *k == self.password {
                    return true;
                }
            }
        }
        match (params.get("u"), params.get("s"), params.get("t")) {
            (Some(_u), Some(s), Some(t)) => *t == md5_hex(format!("{}{}", self.password, s)),
            _ => false,
        }
    }
}

fn envelope_ok(payload: Value) -> Response {
    let mut response = json!({ "subsonic-response": { "status": "ok", "version": "1.16.1", "type": "subsonic-stub", "serverVersion": "6.0.2-stub" } });
    if let (Some(obj), Some(extra)) = (
        response["subsonic-response"].as_object_mut(),
        payload.as_object(),
    ) {
        for (k, v) in extra {
            obj.insert(k.clone(), v.clone());
        }
    }
    Json(response).into_response()
}

/// Comme un vrai Subsonic pur face à un endpoint inconnu : enveloppe
/// `failed` code 0, HTTP 200.
fn failed(code: i64, message: &str) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "subsonic-response": {
                "status": "failed", "version": "1.16.1",
                "error": { "code": code, "message": message }
            }
        })),
    )
        .into_response()
}

/// Porte commune : params communs `v`/`c` requis, auth token requise.
/// Retourne `Some(erreur)` si la requête est refusée.
async fn gate(
    state: &StubState,
    endpoint: &str,
    params: &HashMap<String, String>,
) -> Option<Response> {
    state.record(endpoint);
    apply_latency(state).await;
    if params.get("v").is_none() || params.get("c").is_none() {
        return Some(failed(10, "paramètre v ou c requis"));
    }
    if !state.auth_ok(params) {
        return Some(failed(40, "mauvais credentials"));
    }
    // Simulation d'erreur transitoire : les `fail_first_n` prochains appels
    // reçoivent un 504 comme un reverse proxy qui coupe à 60 s.
    if state.fail_first_n.load(Ordering::SeqCst) > 0 {
        state.fail_first_n.fetch_sub(1, Ordering::SeqCst);
        return Some(
            Response::builder()
                .status(StatusCode::GATEWAY_TIMEOUT)
                .body(axum::body::Body::from("504 Gateway Timeout (simulé)"))
                .expect("réponse 504"),
        );
    }
    None
}

/// Latence artificielle (simule un NAS lent / en plein rescan).
async fn apply_latency(state: &StubState) {
    let ms = state.latency_ms.load(Ordering::SeqCst);
    if ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

// --- Catalogue en dur (avec et sans MBID) ---

struct SongSpec<'a> {
    id: &'a str,
    parent: &'a str,
    album: &'a str,
    artist: &'a str,
    artist_id: &'a str,
    title: &'a str,
    track: i64,
    year: i64,
    mbid: Option<&'a str>,
}

fn song(spec: SongSpec) -> Value {
    let SongSpec {
        id,
        parent,
        album,
        artist,
        artist_id,
        title,
        track,
        year,
        mbid,
    } = spec;
    let album_id = parent;
    let mut s = json!({
        "id": id, "parent": parent, "isDir": false, "title": title,
        "album": album, "artist": artist, "albumId": album_id, "artistId": artist_id,
        "track": track, "year": year, "genre": "Stub", "coverArt": parent,
        "size": 4000000, "contentType": "audio/mpeg", "suffix": "mp3", "duration": 180,
        "bitRate": 320, "path": format!("{artist}/{album}/{title}.mp3"), "discNumber": 1
    });
    if let Some(m) = mbid {
        s["musicBrainzId"] = json!(m);
    }
    s
}

fn album(
    id: &str,
    name: &str,
    artist: &str,
    artist_id: &str,
    year: i64,
    mbid: Option<&str>,
    song_count: i64,
) -> Value {
    let mut a = json!({
        "id": id, "name": name, "artist": artist, "artistId": artist_id,
        "coverArt": id, "songCount": song_count, "duration": 540, "year": year, "genre": "Stub"
    });
    if let Some(m) = mbid {
        a["musicBrainzId"] = json!(m);
    }
    a
}

fn all_albums() -> Vec<Value> {
    vec![
        album(
            "al-1",
            "Album Un",
            "Artiste A",
            "ar-1",
            2020,
            Some("mbid-album-1"),
            3,
        ),
        album("al-2", "Album Deux", "Artiste B", "ar-2", 2021, None, 2),
    ]
}

fn all_songs() -> Vec<Value> {
    vec![
        song(SongSpec {
            id: "so-1",
            parent: "al-1",
            album: "Album Un",
            artist: "Artiste A",
            artist_id: "ar-1",
            title: "Love Song",
            track: 1,
            year: 2020,
            mbid: Some("mbid-song-1"),
        }),
        song(SongSpec {
            id: "so-2",
            parent: "al-1",
            album: "Album Un",
            artist: "Artiste A",
            artist_id: "ar-1",
            title: "Song Sans Mbid",
            track: 2,
            year: 2020,
            mbid: None,
        }),
        song(SongSpec {
            id: "so-3",
            parent: "al-1",
            album: "Album Un",
            artist: "Artiste A",
            artist_id: "ar-1",
            title: "Autre Titre",
            track: 3,
            year: 2020,
            mbid: None,
        }),
        song(SongSpec {
            id: "so-4",
            parent: "al-2",
            album: "Album Deux",
            artist: "Artiste B",
            artist_id: "ar-2",
            title: "Two",
            track: 1,
            year: 2021,
            mbid: None,
        }),
        song(SongSpec {
            id: "so-5",
            parent: "al-2",
            album: "Album Deux",
            artist: "Artiste B",
            artist_id: "ar-2",
            title: "Cinq",
            track: 2,
            year: 2021,
            mbid: None,
        }),
    ]
}

fn artist(id: &str, name: &str, mbid: Option<&str>, album_count: i64) -> Value {
    let mut a = json!({
        "id": id, "name": name, "coverArt": id, "albumCount": album_count
    });
    if let Some(m) = mbid {
        a["musicBrainzId"] = json!(m);
    }
    a
}

// --- Handlers ---

async fn ping(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    state.record("ping");
    if state.fail_ping.load(Ordering::SeqCst) {
        return failed(0, "panne simulée");
    }
    if let Some(e) = gate(&state, "ping", &params).await {
        return e;
    }
    envelope_ok(json!({}))
}

async fn get_artists(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getArtists", &params).await {
        return e;
    }
    envelope_ok(json!({
        "artists": {
            "ignoredArticles": "The",
            "index": [
                { "name": "A", "artist": [artist("ar-1", "Artiste A", Some("mbid-artiste-a"), 1)] },
                { "name": "B", "artist": [artist("ar-2", "Artiste B", None, 1)] }
            ]
        }
    }))
}

async fn get_artist(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getArtist", &params).await {
        return e;
    }
    let id = params.get("id").cloned().unwrap_or_default();
    let (a, albums) = match id.as_str() {
        "ar-1" => (
            artist("ar-1", "Artiste A", Some("mbid-artiste-a"), 1),
            vec![all_albums()[0].clone()],
        ),
        "ar-2" => (
            artist("ar-2", "Artiste B", None, 1),
            vec![all_albums()[1].clone()],
        ),
        _ => return failed(70, "artiste introuvable"),
    };
    let mut detail = a;
    detail["album"] = json!(albums);
    envelope_ok(json!({ "artist": detail }))
}

async fn get_album(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getAlbum", &params).await {
        return e;
    }
    let id = params.get("id").cloned().unwrap_or_default();
    let songs: Vec<Value> = all_songs()
        .into_iter()
        .filter(|s| s["parent"] == id)
        .collect();
    let Some(mut base) = all_albums().into_iter().find(|a| a["id"] == id) else {
        return failed(70, "album introuvable");
    };
    base["song"] = json!(songs);
    envelope_ok(json!({ "album": base }))
}

fn paginate(params: &HashMap<String, String>, total: usize) -> (usize, usize) {
    let size: usize = params
        .get("size")
        .and_then(|v| v.parse().ok())
        .unwrap_or(10)
        .max(1);
    let offset: usize = params
        .get("offset")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    (offset.min(total), (offset + size).min(total))
}

async fn get_album_list2(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getAlbumList2", &params).await {
        return e;
    }
    let albums = all_albums();
    let (from, to) = paginate(&params, albums.len());
    envelope_ok(json!({ "albumList2": { "album": albums[from..to] } }))
}

async fn get_album_list(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getAlbumList", &params).await {
        return e;
    }
    let albums = all_albums();
    let (from, to) = paginate(&params, albums.len());
    envelope_ok(json!({ "albumList": { "album": albums[from..to] } }))
}

async fn search3(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "search3", &params).await {
        return e;
    }
    let query = params
        .get("query")
        .cloned()
        .unwrap_or_default()
        .to_lowercase();
    let songs: Vec<Value> = all_songs()
        .into_iter()
        .filter(|s| {
            query.is_empty()
                || s["title"]
                    .as_str()
                    .is_some_and(|t| t.to_lowercase().contains(&query))
                || s["album"]
                    .as_str()
                    .is_some_and(|t| t.to_lowercase().contains(&query))
                || s["artist"]
                    .as_str()
                    .is_some_and(|t| t.to_lowercase().contains(&query))
        })
        .collect();
    let albums: Vec<Value> = all_albums()
        .into_iter()
        .filter(|a| {
            query.is_empty()
                || a["name"]
                    .as_str()
                    .is_some_and(|t| t.to_lowercase().contains(&query))
        })
        .collect();
    let artists: Vec<Value> = vec![
        artist("ar-1", "Artiste A", Some("mbid-artiste-a"), 1),
        artist("ar-2", "Artiste B", None, 1),
    ]
    .into_iter()
    .filter(|a| {
        query.is_empty()
            || a["name"]
                .as_str()
                .is_some_and(|t| t.to_lowercase().contains(&query))
    })
    .collect();
    envelope_ok(json!({ "searchResult3": { "artist": artists, "album": albums, "song": songs } }))
}

async fn stream(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Some(e) = gate(&state, "stream", &params).await {
        return e;
    }
    let id = params.get("id").cloned().unwrap_or_default();
    let range = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    stream_impl(id, range.as_deref())
}

async fn stream_by_id(
    State(state): State<Arc<StubState>>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Some(e) = gate(&state, "stream", &params).await {
        return e;
    }
    let range = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    stream_impl(id, range.as_deref())
}

fn stream_impl(id: String, range: Option<&str>) -> Response {
    if id.is_empty() || !all_songs().iter().any(|s| s["id"] == id) {
        return failed(70, "morceau introuvable");
    }
    let body = format!("SUBSONIC-STUB-AUDIO-{id}").into_bytes();
    let total = body.len();
    // Range: bytes=a-b → 206 Partial Content (comme un vrai serveur Subsonic).
    if let Some(r) = range.and_then(|r| r.strip_prefix("bytes=")) {
        if let Some((a, b)) = r.split_once('-') {
            if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                let b = b.min(total.saturating_sub(1));
                let chunk = &body[a.min(total)..=b];
                return Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header("content-type", "audio/mpeg")
                    .header("content-range", format!("bytes {a}-{b}/{total}"))
                    .header("content-length", chunk.len())
                    .body(axum::body::Body::from(chunk.to_vec()))
                    .expect("réponse 206");
            }
        }
    }
    Response::builder()
        .header("content-type", "audio/mpeg")
        .body(axum::body::Body::from(body))
        .expect("réponse stub construite")
}

async fn cover_art(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    cover_art_impl(state, params).await
}

async fn cover_art_by_id(
    State(state): State<Arc<StubState>>,
    Path(id): Path<String>,
    Query(mut params): Query<HashMap<String, String>>,
) -> Response {
    params.entry("id".to_string()).or_insert(id);
    cover_art_impl(state, params).await
}

async fn cover_art_impl(state: Arc<StubState>, params: HashMap<String, String>) -> Response {
    if let Some(e) = gate(&state, "getCoverArt", &params).await {
        return e;
    }
    let id = params.get("id").cloned().unwrap_or_default();
    let known = all_albums().iter().any(|a| a["id"] == id)
        || all_songs().iter().any(|s| s["id"] == id)
        || id == "ar-1"
        || id == "ar-2";
    if !known {
        return failed(70, "pas de cover");
    }
    // PNG 1x1 transparent fixe.
    const PNG_1PX: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    Response::builder()
        .header("content-type", "image/png")
        .body(axum::body::Body::from(PNG_1PX))
        .expect("réponse stub construite")
}

/// `getOpenSubsonicExtensions` : en mode OpenSubsonic, annonce une liste
/// d'extensions (avec `apiKeyAuthentication`, `lyrics`, `transcoding`) ;
/// en mode Subsonic pur, se comporte comme `unknown` (erreur code 0).
async fn get_open_subsonic_extensions(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    state.record("getOpenSubsonicExtensions");
    if !state.open_subsonic.load(Ordering::SeqCst) {
        return failed(
            0,
            "endpoint inconnu du stub Subsonic pur: getOpenSubsonicExtensions",
        );
    }
    if let Some(e) = gate(&state, "getOpenSubsonicExtensions", &params).await {
        return e;
    }
    envelope_ok(json!({
        "openSubsonicExtensions": [
            { "name": "apiKeyAuthentication", "versions": [1] },
            { "name": "formPost", "versions": [1] },
            { "name": "lyrics", "versions": [1, 2] },
            { "name": "transcoding", "versions": [1] }
        ]
    }))
}

/// Tout endpoint OpenSubsonic (et tout inconnu) : un Subsonic pur répond
/// `failed` code 0 — aucune extension n'est annoncée.
async fn unknown(
    State(state): State<Arc<StubState>>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> Response {
    let endpoint = uri
        .path()
        .trim_start_matches("/rest/")
        .trim_end_matches(".view")
        .to_string();
    state.record(&endpoint);
    failed(
        0,
        &format!("endpoint inconnu du stub Subsonic pur: {endpoint}"),
    )
}

/// Router du stub. En mode Subsonic pur, `getOpenSubsonicExtensions` répond
/// erreur code 0 (pas d'extensions annoncées) ; tout endpoint inconnu
/// tombe dans `unknown` → erreur code 0.
pub fn router(state: Arc<StubState>) -> Router {
    Router::new()
        .route("/rest/ping", get(ping))
        .route("/rest/ping.view", get(ping))
        .route(
            "/rest/getOpenSubsonicExtensions",
            get(get_open_subsonic_extensions),
        )
        .route(
            "/rest/getOpenSubsonicExtensions.view",
            get(get_open_subsonic_extensions),
        )
        .route("/rest/getArtists", get(get_artists))
        .route("/rest/getArtists.view", get(get_artists))
        .route("/rest/getArtist", get(get_artist))
        .route("/rest/getArtist.view", get(get_artist))
        .route("/rest/getAlbum", get(get_album))
        .route("/rest/getAlbum.view", get(get_album))
        .route("/rest/getAlbumList", get(get_album_list))
        .route("/rest/getAlbumList.view", get(get_album_list))
        .route("/rest/getAlbumList2", get(get_album_list2))
        .route("/rest/getAlbumList2.view", get(get_album_list2))
        .route("/rest/search3", get(search3))
        .route("/rest/search3.view", get(search3))
        .route("/rest/stream", get(stream))
        .route("/rest/stream/{id}", get(stream_by_id))
        .route("/rest/download/{id}", get(stream_by_id))
        .route("/rest/getCoverArt", get(cover_art))
        .route("/rest/getCoverArt/{id}", get(cover_art_by_id))
        .fallback(unknown)
        .with_state(state)
}

/// Lance le stub en mode Subsonic pur (aucune extension OpenSubsonic).
pub async fn spawn(addr: SocketAddr, password: &str) -> (String, Arc<StubState>) {
    spawn_with(addr, password, false).await
}

/// Lance le stub sur `addr` (ex. `127.0.0.1:0`) et retourne son URL de base
/// + l'état partagé (pour inspecter les endpoints appelés).
///
/// `open_subsonic` : `true` = le stub annonce des extensions OpenSubsonic et
/// accepte l'auth `apiKey` (issue #6, B2) ; `false` = Subsonic pur.
pub async fn spawn_with(
    addr: SocketAddr,
    password: &str,
    open_subsonic: bool,
) -> (String, Arc<StubState>) {
    let state = Arc::new(StubState::new(password));
    state.open_subsonic.store(open_subsonic, Ordering::SeqCst);
    let app = router(state.clone());
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("bind du stub");
    let local = listener.local_addr().expect("addr locale");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve du stub");
    });
    (format!("http://{local}"), state)
}
