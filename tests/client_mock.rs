//! Tests du client OpenSubsonic contre un mock conforme spec (axum).
//!
//! Couvre les 7 endpoints de l'issue A1, l'auth token (MD5+salt, vecteur
//! md5sum indépendant) et l'auth apiKey (header), plus les cas d'erreur Subsonic.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

use subnet::client::auth::Auth;
use subnet::client::models::AlbumListType;
use subnet::client::{ClientError, OpenSubsonicClient, Status};

/// Vecteur indépendant : `md5sum` de "secretabc123".
const EXPECTED_TOKEN: &str = "f22ae4f5eacb35c993e910606a413410";
const API_KEY: &str = "test-api-key";

struct Mock {
    saw_api_key_header: Mutex<bool>,
    /// Compteur d'appels sur la route « cible interne » (anti-SSRF).
    target_hits: Mutex<usize>,
}

/// Répond 302 vers une cible interne : un membre malveillant tente de faire
/// suivre la redirection au Hub (SSRF, issue #37).
async fn redirect_evil() -> Response {
    Response::builder()
        .status(StatusCode::FOUND)
        .header("location", "http://169.254.169.254/latest/meta-data/")
        .body(Body::empty())
        .unwrap()
}

/// Cible interne : ne doit JAMAIS être atteinte par le client du Hub.
async fn target(State(mock): State<Arc<Mock>>) -> Response {
    *mock.target_hits.lock().unwrap() += 1;
    Response::builder()
        .header("content-type", "text/plain")
        .body(Body::from("SECRET-METADATA"))
        .unwrap()
}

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

fn ok(payload: Value) -> Response {
    let mut response = json!({ "subsonic-response": { "status": "ok", "version": "1.16.1" } });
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

/// Params communs exigés par la spec : v, c, f.
fn check_common(params: &HashMap<String, String>) -> Option<Response> {
    if params.get("v").map(String::as_str) != Some("1.16.1")
        || params.get("f").map(String::as_str) != Some("json")
        || params.get("c").is_none()
    {
        return Some(failed(0, "paramètres communs v/c/f manquants"));
    }
    None
}

/// Auth exigée : token u=alice,s=abc123,t=md5("secretabc123") OU apiKey en query.
/// (La spec apiKeyAuthentication ne définit que le query param `apiKey` —
/// aucun header, supprimé côté client en #37.)
fn auth_ok(params: &HashMap<String, String>, headers: &HeaderMap, mock: &Mock) -> bool {
    let via_token = params.get("u").map(String::as_str) == Some("alice")
        && params.get("s").map(String::as_str) == Some("abc123")
        && params.get("t").map(String::as_str) == Some(EXPECTED_TOKEN);
    let via_key = params.get("apiKey").map(String::as_str) == Some(API_KEY);
    if headers.get("x-open-subsonic-api-key").is_some() {
        *mock.saw_api_key_header.lock().unwrap() = true;
    }
    via_token || via_key
}

/// Gate commune à tous les endpoints JSON du mock.
fn gate(
    mock: &Mock,
    params: &HashMap<String, String>,
    headers: &HeaderMap,
    payload: Value,
) -> Response {
    if let Some(e) = check_common(params) {
        return e;
    }
    if !auth_ok(params, headers, mock) {
        return failed(40, "mauvais credentials");
    }
    ok(payload)
}

async fn ping(
    State(mock): State<Arc<Mock>>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    gate(&mock, &params, &headers, json!({}))
}

async fn get_artists(
    State(mock): State<Arc<Mock>>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    gate(
        &mock,
        &params,
        &headers,
        json!({
            "artists": {
                "ignoredArticles": "The El",
                "index": [
                    { "name": "A", "artist": [
                        { "id": "ar-1", "name": "Artiste A", "albumCount": 2, "musicBrainzId": "mbid-artiste-a" }
                    ]}
                ]
            }
        }),
    )
}

async fn get_album_list2(
    State(mock): State<Arc<Mock>>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    assert_eq!(
        params.get("type").map(String::as_str),
        Some("alphabeticalByName")
    );
    assert_eq!(params.get("size").map(String::as_str), Some("10"));
    assert_eq!(params.get("offset").map(String::as_str), Some("0"));
    gate(
        &mock,
        &params,
        &headers,
        json!({
            "albumList2": {
                "album": [
                    { "id": "al-1", "name": "Album Un", "artist": "Artiste A", "songCount": 3, "year": 2020, "musicBrainzId": "mbid-album-1" }
                ]
            }
        }),
    )
}

async fn search3(
    State(mock): State<Arc<Mock>>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    assert_eq!(params.get("query").map(String::as_str), Some("love"));
    gate(
        &mock,
        &params,
        &headers,
        json!({
            "searchResult3": {
                "artist": [],
                "album": [],
                "song": [
                    { "id": "so-1", "parent": "al-1", "title": "Love Song", "album": "Album Un",
                      "artist": "Artiste A", "track": 1, "year": 2020, "duration": 180,
                      "size": 4000000, "suffix": "mp3", "contentType": "audio/mpeg",
                      "musicBrainzId": "mbid-song-1" }
                ]
            }
        }),
    )
}

async fn extensions(
    State(mock): State<Arc<Mock>>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    gate(
        &mock,
        &params,
        &headers,
        json!({
            "openSubsonicExtensions": [
                { "name": "apiKeyAuthentication", "versions": [1] },
                { "name": "formPost", "versions": [1] }
            ]
        }),
    )
}

async fn stream(
    State(mock): State<Arc<Mock>>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let id = params.get("id").cloned().unwrap_or_default();
    if id == "err" {
        return failed(70, "Données introuvables");
    }
    if let Some(e) = check_common(&params) {
        return e;
    }
    if !auth_ok(&params, &headers, &mock) {
        return failed(40, "mauvais credentials");
    }
    if headers.get("range").and_then(|v| v.to_str().ok()) == Some("bytes=0-99") {
        return Response::builder()
            .status(StatusCode::PARTIAL_CONTENT)
            .header("content-type", "audio/mpeg")
            .body(Body::from(&b"FAKE-AUDIO-RANGE"[..]))
            .unwrap();
    }
    Response::builder()
        .header("content-type", "audio/mpeg")
        .body(Body::from(&b"FAKE-AUDIO"[..]))
        .unwrap()
}

async fn cover_art(
    State(mock): State<Arc<Mock>>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let id = params.get("id").cloned().unwrap_or_default();
    if id == "err" {
        return failed(70, "Pas de cover");
    }
    if let Some(e) = check_common(&params) {
        return e;
    }
    if !auth_ok(&params, &headers, &mock) {
        return failed(40, "mauvais credentials");
    }
    assert_eq!(params.get("size").map(String::as_str), Some("300"));
    Response::builder()
        .header("content-type", "image/png")
        .body(Body::from(&b"PNG-FAKE"[..]))
        .unwrap()
}

async fn spawn_mock() -> (String, Arc<Mock>) {
    let mock = Arc::new(Mock {
        saw_api_key_header: Mutex::new(false),
        target_hits: Mutex::new(0),
    });
    let app = Router::new()
        .route("/rest/ping.view", get(ping))
        .route("/rest/ping", get(ping))
        .route("/rest/getArtists.view", get(get_artists))
        .route("/rest/getAlbumList2.view", get(get_album_list2))
        .route("/rest/search3.view", get(search3))
        .route("/rest/getOpenSubsonicExtensions.view", get(extensions))
        .route("/rest/getOpenSubsonicExtensions", get(extensions))
        .route("/rest/stream", get(stream))
        .route("/rest/getCoverArt", get(cover_art))
        .route("/rest/redirect-evil", get(redirect_evil))
        .route("/rest/target", get(target))
        .with_state(mock.clone());
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (format!("http://{addr}"), mock)
}

#[tokio::test]
async fn auth_token_md5_salt_is_sent_as_query_params() {
    let (base, _mock) = spawn_mock().await;
    let client = OpenSubsonicClient::new(&base, Auth::token_with_salt("alice", "secret", "abc123"));
    // Le mock exige u=alice, s=abc123, t=md5("secretabc123") (vecteur md5sum indépendant).
    client.ping().await.expect("ping avec auth token");
    assert_eq!(
        EXPECTED_TOKEN,
        subnet::client::auth::md5_hex("secretabc123")
    );
}

#[tokio::test]
async fn auth_api_key_is_sent_as_query_param_only() {
    let (base, mock) = spawn_mock().await;
    let client = OpenSubsonicClient::new(&base, Auth::api_key(API_KEY));
    // Auth acceptée via le query param apiKey (seule forme spec).
    client.ping().await.expect("ping avec auth apiKey (query)");
    // Aucun header hors spec ne doit partir (transmis aux hôtes de redirection sinon — #37).
    assert!(
        !*mock.saw_api_key_header.lock().unwrap(),
        "le header x-open-subsonic-api-key ne doit plus être envoyé"
    );
}

#[tokio::test]
async fn wrong_credentials_yield_subsonic_error_40() {
    let (base, _mock) = spawn_mock().await;
    let client = OpenSubsonicClient::new(&base, Auth::token_with_salt("alice", "wrong", "abc123"));
    let err = client.ping().await.unwrap_err();
    match err {
        ClientError::Subsonic { code, .. } => assert_eq!(code, 40),
        other => panic!("attendu ClientError::Subsonic, reçu {other:?}"),
    }
}

#[tokio::test]
async fn all_seven_endpoints_covered() {
    let (base, _mock) = spawn_mock().await;
    let client = OpenSubsonicClient::new(&base, Auth::token_with_salt("alice", "secret", "abc123"));

    // 1. ping
    let _ping = client.ping().await.unwrap();

    // 2. getArtists
    let artists = client.get_artists().await.unwrap();
    assert_eq!(artists.ignored_articles, "The El");
    assert_eq!(artists.index[0].artist[0].name, "Artiste A");
    assert_eq!(
        artists.index[0].artist[0].music_brainz_id.as_deref(),
        Some("mbid-artiste-a")
    );

    // 3. getAlbumList2
    let albums = client
        .get_album_list2(AlbumListType::AlphabeticalByName, 10, 0)
        .await
        .unwrap();
    assert_eq!(albums.albums[0].id, "al-1");
    assert_eq!(albums.albums[0].year, Some(2020));

    // 4. search3
    let results = client.search3("love", 5, 5, 5).await.unwrap();
    assert_eq!(results.song[0].id, "so-1");
    assert_eq!(results.song[0].title, "Love Song");
    assert_eq!(
        results.song[0].music_brainz_id.as_deref(),
        Some("mbid-song-1")
    );

    // 5. getOpenSubsonicExtensions
    let exts = client.get_open_subsonic_extensions().await.unwrap();
    assert!(exts.iter().any(|e| e.name == "apiKeyAuthentication"));

    // 6. stream (binaire)
    let resp = client.stream("so-1", None).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.bytes().await.unwrap();
    assert_eq!(&bytes[..], b"FAKE-AUDIO");

    // stream avec Range → 206
    let resp = client.stream("so-1", Some("bytes=0-99")).await.unwrap();
    assert_eq!(resp.status(), StatusCode::PARTIAL_CONTENT);

    // 7. getCoverArt (binaire)
    let art = client.get_cover_art("al-1", Some(300)).await.unwrap();
    assert_eq!(&art[..], b"PNG-FAKE");

    // Issue #58 (SEC-N5) : aucune URL signée n'est construite côté client —
    // en v1 le flux est 100 % relayé via le Hub, une 302 embarquerait le
    // credential du compte de service dans l'URL remise au client.
}

#[tokio::test]
async fn stream_and_cover_unknown_id_yield_subsonic_error_70() {
    let (base, _mock) = spawn_mock().await;
    let client = OpenSubsonicClient::new(&base, Auth::token_with_salt("alice", "secret", "abc123"));
    let err = client.stream("err", None).await.unwrap_err();
    match err {
        ClientError::Subsonic { code, .. } => assert_eq!(code, 70),
        other => panic!("attendu ClientError::Subsonic, reçu {other:?}"),
    }
    let err = client.get_cover_art("err", None).await.unwrap_err();
    match err {
        ClientError::Subsonic { code, .. } => assert_eq!(code, 70),
        other => panic!("attendu ClientError::Subsonic, reçu {other:?}"),
    }
}

#[tokio::test]
async fn subsonic_response_envelope_parsing() {
    let raw =
        r#"{"subsonic-response":{"status":"ok","version":"1.16.1","serverVersion":"0.58.0"}}"#;
    let parsed: subnet::client::SubsonicResponse<Value> = serde_json::from_str(raw).unwrap();
    assert_eq!(parsed.status, Status::Ok);
    assert_eq!(parsed.version, "1.16.1");
    let data = parsed.data.unwrap();
    assert_eq!(data["serverVersion"], "0.58.0");

    let raw = r#"{"subsonic-response":{"status":"failed","version":"1.16.1","error":{"code":40,"message":"bad"}}}"#;
    let parsed: subnet::client::SubsonicResponse<Value> = serde_json::from_str(raw).unwrap();
    assert_eq!(parsed.status, Status::Failed);
    assert_eq!(parsed.error.unwrap().code, 40);
}

/// Issue #37 (N2, SSRF par redirection) : le client du Hub ne suit JAMAIS une
/// redirection de membre — la 3xx est refusée et la cible interne n'est pas
/// contactée.
#[tokio::test]
async fn redirect_from_member_is_refused_and_not_followed() {
    let (base, mock) = spawn_mock().await;
    let client = OpenSubsonicClient::new(&base, Auth::token_with_salt("alice", "secret", "abc123"));

    let err = client
        .fetch_binary("redirect-evil", &[], None)
        .await
        .expect_err("une redirection de membre doit être refusée");
    match err {
        ClientError::RedirectRefused(status) => assert_eq!(status, StatusCode::FOUND),
        other => panic!("attendu RedirectRefused, reçu {other:?}"),
    }
    assert_eq!(
        *mock.target_hits.lock().unwrap(),
        0,
        "la cible de la redirection ne doit jamais être contactée"
    );
}

// --- Niveaux de log des appels membres (issue #22 / F1) ---
//
// Un appel membre réussi n'encombre plus les logs INFO : la métrique
// `client.call` passe en DEBUG. Une réponse `status: failed` d'un membre
// (erreur Subsonic) est loguée en WARN avec code et message — jamais la query
// (elle porte l'auth du compte de service).

/// Buffer partagé écrivable, utilisé comme `MakeWriter` du subscriber de test.
#[derive(Clone, Default)]
struct LogBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
    type Writer = LogBuf;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Événements `client.call` capturés, sous forme d'objets JSON aplatis.
fn client_call_events(buf: &LogBuf) -> Vec<Value> {
    let raw = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    raw.lines()
        .filter(|l| l.starts_with('{'))
        .map(|l| serde_json::from_str(l).expect("ligne de log JSON"))
        .filter(|v: &Value| v["metric"] == "client.call")
        .collect()
}

/// Appel réussi → DEBUG (plus INFO) ; erreur Subsonic du membre → WARN avec
/// code et message, sur endpoint JSON (`call`) comme binaire (`binary`).
#[tokio::test]
async fn appel_membre_ok_en_debug_erreur_subsonic_en_warn() {
    let buf = LogBuf::default();
    // Subscriber JSON global vers le buffer (une seule init par process de test).
    let _ = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .json()
        .flatten_event(true)
        .with_max_level(tracing::Level::TRACE)
        .try_init();

    let (base, _mock) = spawn_mock().await;
    let client = OpenSubsonicClient::new(&base, Auth::token_with_salt("alice", "secret", "abc123"));

    // Succès (HTTP 200 + status ok) : ping.
    client.ping().await.expect("ping ok");
    // Erreur Subsonic code 70 sur un endpoint binaire (stream?id=err).
    let err = client.stream("err", None).await.unwrap_err();
    assert!(
        matches!(err, ClientError::Subsonic { code: 70, .. }),
        "{err:?}"
    );
    // Erreur Subsonic code 40 sur un endpoint JSON (mauvais credentials).
    let bad = OpenSubsonicClient::new(&base, Auth::token_with_salt("alice", "wrong", "abc123"));
    let err = bad.ping().await.unwrap_err();
    assert!(
        matches!(err, ClientError::Subsonic { code: 40, .. }),
        "{err:?}"
    );

    let calls = client_call_events(&buf);
    // Succès : métrique client.call en DEBUG, jamais en INFO.
    assert!(
        calls
            .iter()
            .any(|v| v["level"] == "DEBUG" && v["endpoint"] == "ping.view"),
        "appel ok tracé en DEBUG : {calls:?}"
    );
    assert!(
        !calls.iter().any(|v| v["level"] == "INFO"),
        "aucun appel membre ne doit plus être tracé en INFO : {calls:?}"
    );
    // Erreurs Subsonic : WARN avec code, sur les deux familles d'appels.
    assert!(
        calls
            .iter()
            .any(|v| v["level"] == "WARN" && v["code"] == 70 && v["endpoint"] == "stream"),
        "erreur Subsonic 70 (binaire) tracée en WARN avec le code : {calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|v| v["level"] == "WARN" && v["code"] == 40 && v["endpoint"] == "ping.view"),
        "erreur Subsonic 40 (JSON) tracée en WARN avec le code : {calls:?}"
    );
    // Le message de l'erreur est tracé sous `error_message` : le champ `message`
    // est réservé par l'event tracing (règle SonarCloud rust:S6677).
    assert!(
        calls.iter().any(|v| v["level"] == "WARN"
            && v["code"] == 70
            && v["error_message"] == "Données introuvables"),
        "message de l'erreur Subsonic tracé sous error_message : {calls:?}"
    );
}

/// Membre injoignable : l'erreur de transport est tracée **sans** l'URL, qui
/// porte les credentials (invariant §3).
#[tokio::test]
async fn membre_injoignable_aucun_credential_dans_les_logs() {
    let buf = LogBuf::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .json()
        .flatten_event(true)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    // Port libéré aussitôt : la connexion est refusée.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .expect("port local")
        .port();
    let client = OpenSubsonicClient::new(
        format!("http://127.0.0.1:{port}"),
        Auth::token_with_salt("alice", "secret", "abc123"),
    );
    client.ping().await.expect_err("ping");
    client.stream("so-1", None).await.expect_err("stream");

    let calls = client_call_events(&buf);
    assert_eq!(calls.len(), 2, "{calls:?}");
    for call in calls {
        let line = call.to_string();
        for secret in ["u=alice", "abc123", "t=", "/rest/"] {
            assert!(!line.contains(secret), "'{secret}' dans {line}");
        }
    }
}
