//! Tests d'intégration de l'issue #29 (A5) : un membre **Subsonic 1.13+ pur**
//! (stub sans aucune extension OpenSubsonic, auth token uniquement) comme
//! premier membre feuille du Hub.
//!
//! Couvre les critères d'acceptation :
//! - démarrage avec un manifeste mono-membre signé, sans erreur bloquante ;
//! - `ping` OK/KO → membre sain/dégradé, requêtes dégradées proprement ;
//! - `getOpenSubsonicExtensions` absent → **aucun appel hors noyau 1.13+**
//!   (vérifié via la liste des endpoints appelés chez le stub) ;
//! - `search3` via la facade renvoie les résultats du membre, IDs composés,
//!   sans MBID requis ;
//! - l'index global se remplit via le fallback heuristique, entrées tracées
//!   « mode dégradé » (`MatchStatus::Heuristic`) ;
//! - `stream` de bout en bout : 302 signée (auth du compte de service +
//!   jeton HMAC) vers le membre, et repli relais ;
//! - `getAlbumList2` / `getArtists` / `getAlbum` / `getCoverArt` acheminés.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};

use subnet::app::AppState;
use subnet::client::auth::md5_hex;
use subnet::config::{Config, MemberConfig, UserConfig};
use subnet::domain::{ComposedId, LocalId, MemberId, MusicBrainzId};
use subnet::index::{IndexEntry, MatchStatus};
use subnet::registry::member::Transport;
use subnet::stream::token::StreamToken;
use subnet::subsonic_stub;

const STUB_PASSWORD: &str = "stub-password";
const MEMBER_ID: &str = "nas";

// Utilisateurs du Hub côté facade (issue #35) : token legacy ou apiKey.
const ALICE_PASS: &str = "alice-pass";
const BOB_PASS: &str = "bob-pass";
const CAROL_API_KEY: &str = "carol-api-key";
/// Salt fixe pour des tokens reproductibles dans les tests.
const AUTH_SALT: &str = "abc123";

/// Query d'auth facade pour un utilisateur au mot de passe :
/// `u`/`s`/`t` avec `t = md5hex(password + s)`.
fn auth_q(user: &str, pass: &str) -> String {
    format!(
        "u={user}&s={AUTH_SALT}&t={}",
        md5_hex(format!("{pass}{AUTH_SALT}"))
    )
}

// --- Helpers ---

fn temp_db_url() -> String {
    static N: AtomicUsize = AtomicUsize::new(0);
    let mut p = std::env::temp_dir();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    p.push(format!(
        "subnet-a5-test-{}-{}-{nanos}.db",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    format!("sqlite://{}?mode=rwc", p.display())
}

fn test_config(member_url: &str, transport: Transport) -> Config {
    Config {
        listen_addr: "127.0.0.1:0".to_string(),
        database_url: temp_db_url(),
        manifest_signing_key: format!("hex:{}", "00".repeat(32)),
        stream_token_secret: format!("hex:{}", "11".repeat(32)),
        stream_token_ttl_secs: 300,
        scan_interval_secs: 3600,
        member_request_timeout_secs: 120,
        allow_nested: false,
        users: vec![
            UserConfig {
                name: "alice".to_string(),
                password: Some(ALICE_PASS.to_string()),
                api_key: None,
            },
            UserConfig {
                name: "bob".to_string(),
                password: Some(BOB_PASS.to_string()),
                api_key: None,
            },
            UserConfig {
                name: "carol".to_string(),
                password: None,
                api_key: Some(CAROL_API_KEY.to_string()),
            },
        ],
        members: vec![MemberConfig {
            id: MEMBER_ID.to_string(),
            url: member_url.to_string(),
            transport,
            service_user: "subnet".to_string(),
            // Subsonic pur : pas d'apiKey, auth token legacy via le mot de passe.
            api_key: None,
            password: Some(STUB_PASSWORD.to_string()),
        }],
    }
}

/// Stub + Hub construits, santé rafraîchie (évite de dupliquer le setup dans
/// chaque test).
async fn hub_with_stub(
    transport: Transport,
) -> (String, std::sync::Arc<subsonic_stub::StubState>, AppState) {
    let (stub_url, stub) =
        subsonic_stub::spawn(SocketAddr::from(([127, 0, 0, 1], 0)), STUB_PASSWORD).await;
    let state = AppState::build(test_config(&stub_url, transport))
        .await
        .expect("build du Hub");
    state.registry.refresh_health().await;
    (stub_url, stub, state)
}

async fn spawn_hub(state: AppState) -> String {
    let app = subnet::facade::router(state);
    let listener = tokio::net::TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

fn http_no_redirect() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

async fn get_json(http: &reqwest::Client, url: &str) -> Value {
    let resp = http.get(url).send().await.unwrap();
    assert_eq!(resp.status(), 200, "{url}");
    resp.json().await.unwrap()
}

/// Endpoints du noyau Subsonic 1.13+ (plus l'appel de découverte des extensions).
const CORE_ENDPOINTS: [&str; 9] = [
    "ping",
    "getOpenSubsonicExtensions",
    "getArtists",
    "getArtist",
    "getAlbum",
    "getAlbumList",
    "getAlbumList2",
    "search3",
    "getCoverArt",
];
// `stream` est binaire : vérifié à part.

fn assert_core_only(called: &[String]) {
    for ep in called {
        assert!(
            CORE_ENDPOINTS.contains(&ep.as_str()) || ep == "stream",
            "appel hors noyau Subsonic 1.13+ vers le membre : {ep} (appelés: {called:?})"
        );
    }
}

// --- Tests ---

/// Critère : le Hub démarre avec un manifeste mono-membre signé (Subsonic pur),
/// `ping` OK → membre sain ; `getOpenSubsonicExtensions` absent → capacités
/// vides (mode noyau), et **aucun appel hors noyau** n'est tenté ensuite.
#[tokio::test]
async fn hub_starts_with_single_subsonic_member_and_stays_on_core() {
    let (_stub_url, stub, state) = hub_with_stub(Transport::Direct).await;

    // Manifeste signé chargé, un seul membre.
    let manifest = state.registry.signed_manifest();
    assert_eq!(manifest.manifest.members.len(), 1);
    assert_eq!(manifest.manifest.members[0].id, MEMBER_ID);
    assert!(!manifest.manifest.allow_nested);

    state.registry.refresh_health().await;
    let members = state.registry.members().await;
    assert_eq!(members.len(), 1);
    assert!(members[0].healthy, "ping OK → membre sain");
    assert!(
        members[0].capabilities.is_empty(),
        "Subsonic pur : aucune extension annoncée → mode noyau 1.13+"
    );

    // Scan complet du catalogue.
    state.scan_now().await.expect("scan");
    assert_core_only(&stub.called_endpoints());

    // Index rempli : 5 morceaux, 1 avec MBID (exact), 4 sans MBID (mode dégradé).
    let all = state.store.search("", 100).await.unwrap();
    assert_eq!(all.len(), 5, "tout le catalogue du stub est indexé");
    let degraded = state
        .store
        .count_by_status(&MemberId(MEMBER_ID.into()), MatchStatus::Heuristic)
        .await
        .unwrap();
    let exact = state
        .store
        .count_by_status(&MemberId(MEMBER_ID.into()), MatchStatus::ExactMbid)
        .await
        .unwrap();
    assert_eq!(
        degraded, 4,
        "entrées sans MBID tracées mode dégradé (heuristique)"
    );
    assert_eq!(exact, 1);
    assert!(all
        .iter()
        .all(|e| e.match_status.is_degraded() || e.mbid.is_some()));

    // Toujours aucun appel hors noyau après le scan.
    assert_core_only(&stub.called_endpoints());
}

/// Critère : `ping` KO → membre dégradé ; les requêtes dégradent proprement
/// (pas de crash) ; le scan ne touche pas le membre dégradé.
#[tokio::test]
async fn ping_ko_degrades_member_gracefully() {
    let (_stub_url, stub, state) = hub_with_stub(Transport::Direct).await;
    state.scan_now().await.unwrap();
    let before = state.store.count().await.unwrap();
    assert_eq!(before, 5);

    // Panne simulée du membre.
    stub.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health().await;
    let members = state.registry.members().await;
    assert!(!members[0].healthy, "ping KO → membre dégradé");
    assert!(members[0].capabilities.is_empty());

    // Requête via la facade : enveloppe `failed` propre, pas de crash.
    let hub = spawn_hub(state.clone()).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);
    let resp = http
        .get(format!(
            "{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["subsonic-response"]["status"], "failed");

    // Le scan saute le membre dégradé : l'index n'est pas vidé.
    state.scan_now().await.unwrap();
    assert_eq!(
        state.store.count().await.unwrap(),
        5,
        "pas de rescan du membre KO"
    );

    // Retour à la normale.
    stub.fail_ping.store(false, Ordering::SeqCst);
    state.registry.refresh_health().await;
    assert!(state.registry.members().await[0].healthy);
}

/// Critères : `search3` via la facade renvoie les résultats du membre Subsonic
/// avec IDs composés, sans MBID requis ; `getArtists` / `getAlbumList2` /
/// `getAlbum` / `getCoverArt` acheminés vers le membre.
#[tokio::test]
async fn facade_serves_subsonic_member_with_composed_ids() {
    let (_stub_url, stub, state) = hub_with_stub(Transport::Direct).await;
    state.scan_now().await.unwrap();
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    // ping de la facade.
    let body = get_json(
        &http,
        &format!("{hub}/rest/ping.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");

    // getOpenSubsonicExtensions : liste vide (aucune extension côté membre).
    let body = get_json(
        &http,
        &format!("{hub}/rest/getOpenSubsonicExtensions.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(
        body["subsonic-response"]["openSubsonicExtensions"],
        json!([]),
        "Subsonic pur → facade n'annonce aucune extension"
    );

    // search3 : résultats du membre, id composé `nas.so-1`, MBID conservé quand présent.
    let body = get_json(
        &http,
        &format!("{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap();
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0]["id"], "nas.so-1");
    assert_eq!(songs[0]["title"], "Love Song");
    assert_eq!(songs[0]["musicBrainzId"], "mbid-song-1");
    assert_eq!(songs[0]["albumId"], "nas.al-1");

    // search3 sans MBID requis : query vide → tout le catalogue, ids composés.
    let body = get_json(
        &http,
        &format!("{hub}/rest/search3.view?query=&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap();
    assert_eq!(songs.len(), 5);
    assert!(songs
        .iter()
        .all(|s| s["id"].as_str().unwrap().starts_with("nas.")));

    // getArtists.
    let body = get_json(
        &http,
        &format!("{hub}/rest/getArtists.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    let artists = &body["subsonic-response"]["artists"]["index"][0]["artist"];
    assert_eq!(artists[0]["id"], "nas.ar-1");

    // getAlbumList2.
    let body = get_json(
        &http,
        &format!(
            "{hub}/rest/getAlbumList2.view?type=alphabeticalByName&size=10&offset=0&v=1.16.1&c=test&f=json&{auth}"
        ),
    )
    .await;
    let albums = body["subsonic-response"]["albumList2"]["album"]
        .as_array()
        .unwrap();
    assert_eq!(albums.len(), 2);
    assert_eq!(albums[0]["id"], "nas.al-1");
    assert_eq!(albums[0]["artistId"], "nas.ar-1");

    // getAlbum (id composé en entrée).
    let body = get_json(
        &http,
        &format!("{hub}/rest/getAlbum.view?id=nas.al-1&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["album"]["id"], "nas.al-1");
    let songs = body["subsonic-response"]["album"]["song"]
        .as_array()
        .unwrap();
    assert_eq!(songs.len(), 3);
    assert_eq!(songs[0]["id"], "nas.so-1");

    // getCoverArt (id composé) → binaire proxied.
    let resp = http
        .get(format!(
            "{hub}/rest/getCoverArt?id=nas.al-1&size=300&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    let bytes = resp.bytes().await.unwrap();
    assert!(bytes.starts_with(b"\x89PNG"), "cover PNG renvoyée");

    // Aucun appel hors noyau vers le membre.
    assert_core_only(&stub.called_endpoints());
}

/// Critères : `stream` de bout en bout — 302 signée vers le membre (auth du
/// compte de service en query + jeton HMAC du Hub), puis le client suit la
/// redirection et obtient le flux ; le jeton HMAC est vérifiable et scopé.
#[tokio::test]
async fn stream_302_signed_then_followed_by_client() {
    let (stub_url, _stub, state) = hub_with_stub(Transport::Direct).await;
    let secret = vec![0x11u8; 32]; // stream_token_secret du test_config
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    let resp = http
        .get(format!(
            "{hub}/rest/stream?id=nas.so-1&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 307, "302 signée (307 Temporary Redirect)");
    let location = resp
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        location.starts_with(&format!("{stub_url}/rest/stream")),
        "Location vers le membre: {location}"
    );
    assert!(location.contains("id=so-1"));
    // Auth du compte de service embarquée en query (token legacy, Subsonic pur).
    assert!(
        location.contains("u=subnet"),
        "user du compte de service: {location}"
    );
    assert!(location.contains("s=") && location.contains("t="));
    // Jeton HMAC du Hub embarqué, vérifiable et scopé (contenu + user + TTL).
    let token_raw = location
        .split("subnetToken=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap()
        .to_string();
    let token = StreamToken::verify(&token_raw, &secret).expect("jeton HMAC valide");
    assert_eq!(token.member, MemberId(MEMBER_ID.into()));
    assert_eq!(token.content_id, LocalId("so-1".into()));
    assert_eq!(token.user.0, "alice");

    // Le client suit la redirection : le stub authentifie le compte de service
    // et renvoie le flux binaire.
    let resp = http.get(&location).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("content-type").unwrap(), "audio/mpeg");
    let body = resp.bytes().await.unwrap();
    assert_eq!(&body[..], b"SUBSONIC-STUB-AUDIO-so-1");
}

/// Critère : repli relais — membre en `transport = "relay"` (NAT) : le Hub
/// relaye le flux lui-même, de bout en bout.
#[tokio::test]
async fn stream_relay_fallback_end_to_end() {
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Relay).await;
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = auth_q("bob", BOB_PASS);

    let resp = http
        .get(format!(
            "{hub}/rest/stream?id=nas.so-2&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "relais : flux servi par le Hub");
    assert_eq!(resp.headers().get("content-type").unwrap(), "audio/mpeg");
    let body = resp.bytes().await.unwrap();
    assert_eq!(&body[..], b"SUBSONIC-STUB-AUDIO-so-2");
}

/// Le scan alimente l'index avec les bonnes entrées (détail par entrée).
#[tokio::test]
async fn scan_indexes_songs_with_heuristic_fallback_traced() {
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Direct).await;
    state.scan_now().await.unwrap();
    let entries = state.store.search("", 100).await.unwrap();
    assert_eq!(entries.len(), 5);
    let so1 = entries
        .iter()
        .find(|e| e.local_id.0 == "so-1")
        .expect("so-1 indexé");
    assert_eq!(so1.mbid, Some(MusicBrainzId("mbid-song-1".into())));
    assert_eq!(so1.match_status, MatchStatus::ExactMbid);
    assert_eq!(so1.composed_id().to_string(), "nas.so-1");
    let so2 = entries
        .iter()
        .find(|e| e.local_id.0 == "so-2")
        .expect("so-2 indexé");
    assert_eq!(so2.mbid, None);
    assert_eq!(
        so2.match_status,
        MatchStatus::Heuristic,
        "sans MBID → mode dégradé tracé"
    );
    assert!(so2.match_status.is_degraded());
    assert_eq!(so2.title, "Song Sans Mbid");
    assert_eq!(so2.artist, "Artiste A");
    assert_eq!(so2.album, "Album Un");
    assert_eq!(so2.year, Some(2020));
}

/// Un rescan complet remplace les entrées du membre (l'index est un cache :
/// un morceau disparu du membre disparaît de l'index).
#[tokio::test]
async fn rescan_replaces_member_entries() {
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Direct).await;
    state.scan_now().await.unwrap();
    assert_eq!(state.store.count().await.unwrap(), 5);
    // Rescan : delete_member + réinsertion → toujours 5, pas de doublon.
    state.scan_now().await.unwrap();
    assert_eq!(state.store.count().await.unwrap(), 5);
}

/// Config : un membre Subsonic pur déclare son compte de service par mot de
/// passe (pas d'apiKey) ; un membre sans aucun credential est rejeté.
#[tokio::test]
async fn config_requires_a_service_credential() {
    let dir = std::env::temp_dir();
    let path = dir.join(format!("subnet-a5-config-{}.toml", std::process::id()));
    std::fs::write(
        &path,
        r#"
listen_addr = "127.0.0.1:0"
database_url = "sqlite://test.db?mode=rwc"
manifest_signing_key = "hex:0000000000000000000000000000000000000000000000000000000000000000"
stream_token_secret = "hex:1111111111111111111111111111111111111111111111111111111111111111"
stream_token_ttl_secs = 300
scan_interval_secs = 3600
allow_nested = false

[[users]]
name = "alice"
password = "change-me"

[[members]]
id = "nas"
url = "http://127.0.0.1:4599"
transport = "direct"
service_user = "subnet"
"#,
    )
    .unwrap();
    let err = Config::load(&path).expect_err("membre sans api_key ni password → rejeté");
    assert!(err.to_string().contains("credential"), "{err}");
    std::fs::remove_file(&path).ok();
}

/// Jetons HMAC : round-trip sign/verify, mauvais secret rejeté, expiration
/// rejetée (TTL court), comparaison en temps constant (verify_slice).
#[tokio::test]
async fn stream_token_sign_verify_expiry() {
    use time::OffsetDateTime;
    let secret = vec![0x42u8; 32];
    let token = StreamToken {
        member: MemberId("nas".into()),
        content_id: LocalId("so-1".into()),
        user: subnet::identity::HubUser("alice".into()),
        exp: OffsetDateTime::now_utc() + time::Duration::minutes(5),
    };
    let signed = token.sign(&secret);
    let verified = StreamToken::verify(&signed, &secret).expect("verify OK");
    assert_eq!(verified.member, token.member);
    assert_eq!(verified.content_id, token.content_id);
    assert_eq!(verified.user, token.user);

    // Mauvais secret → rejeté.
    assert!(StreamToken::verify(&signed, &[0x00u8; 32]).is_err());
    // Payload altéré → rejeté.
    let tampered = signed.replacen("so-1", "so-2", 1);
    assert!(StreamToken::verify(&tampered, &secret).is_err());
    // Expiré → rejeté.
    let expired = StreamToken {
        exp: OffsetDateTime::now_utc() - time::Duration::minutes(1),
        ..token.clone()
    };
    let signed_expired = expired.sign(&secret);
    assert!(StreamToken::verify(&signed_expired, &secret).is_err());
}

/// L'index refuse toujours de stocker un segment hors schéma (invariant §1),
/// même venant d'un scan.
#[tokio::test]
async fn index_rejects_out_of_schema_segment() {
    use sqlx::sqlite::SqlitePoolOptions;
    use subnet::index::IndexStore;
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect("sqlite::memory:")
        .await
        .unwrap();
    let store = IndexStore::from_pool(pool);
    store.migrate().await.unwrap();
    let mut bad = entry("nas", "so-1");
    bad.local_id = LocalId("so.1".into());
    assert!(store.upsert(&bad).await.is_err());
    // L'id composé d'une entrée valide reste round-trip via la base.
    let ok = entry("nas", "so-1");
    store.upsert(&ok).await.unwrap();
    let id: ComposedId = "nas.so-1".parse().unwrap();
    let found = store.find_by_composed(&id).await.unwrap();
    assert_eq!(found.len(), 1);
}

/// Robustesse du scan (issue #29, NAS réel) : un 504 transitoire (reverse
/// proxy qui coupe à 60 s, NAS en plein rescan) est réessayé, le scan réussit.
#[tokio::test]
async fn scan_retries_on_transient_504() {
    let (_stub_url, stub, state) = hub_with_stub(Transport::Direct).await;
    // Les 2 premiers appels du scan (getAlbumList2 page 0) prennent un 504.
    stub.fail_first_n.store(2, Ordering::SeqCst);
    state
        .scan_now()
        .await
        .expect("scan OK malgré les 504 transitoires");
    let entries = state.store.search("", 100).await.unwrap();
    assert_eq!(entries.len(), 5, "le retry a permis de terminer le scan");
}

/// Latence artificielle (NAS lent) : le timeout par défaut (120 s) laisse
/// passer, le scan aboutit.
#[tokio::test]
async fn scan_tolerates_latency() {
    let (_stub_url, stub, state) = hub_with_stub(Transport::Direct).await;
    stub.latency_ms.store(50, Ordering::SeqCst);
    state.scan_now().await.unwrap();
    assert_eq!(state.store.count().await.unwrap(), 5);
}

/// La facade refuse proprement un id non composé (pas d'id « nu » accepté).
#[tokio::test]
async fn facade_rejects_bare_local_id() {
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Direct).await;
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);
    let resp = http
        .get(format!(
            "{hub}/rest/stream?id=so-1&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 400, "id nu rejeté");
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["subsonic-response"]["status"], "failed");
}

/// `getAlbumList` legacy (v1) aussi acheminé.
#[tokio::test]
async fn facade_serves_get_album_list_legacy() {
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Direct).await;
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);
    let body = get_json(
        &http,
        &format!(
            "{hub}/rest/getAlbumList.view?type=alphabeticalByName&size=10&offset=0&v=1.16.1&c=test&f=json&{auth}"
        ),
    )
    .await;
    let albums = body["subsonic-response"]["albumList"]["album"]
        .as_array()
        .unwrap();
    assert_eq!(albums.len(), 2);
    assert_eq!(albums[0]["id"], "nas.al-1");
}

/// Issue #35 (C1) : la facade exige une authentification sur **tous** les
/// endpoints `/rest/*` — sans credentials, avec `u` seul, ou avec un mauvais
/// token/apiKey → 401 + code Subsonic 40. Le `u` non vérifié ne suffit pas.
#[tokio::test]
async fn facade_rejects_unauthenticated_requests() {
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Direct).await;
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();

    let bad_urls = [
        // aucun credential
        format!("{hub}/rest/ping.view?v=1.16.1&c=test&f=json"),
        format!("{hub}/rest/search3.view?query=&v=1.16.1&c=test&f=json"),
        format!("{hub}/rest/stream?id=nas.so-1&v=1.16.1&c=test&f=json"),
        // `u` seul, sans s/t ni apiKey : jamais suffisant
        format!("{hub}/rest/search3.view?query=&v=1.16.1&c=test&f=json&u=alice"),
        // mauvais token
        format!("{hub}/rest/search3.view?query=&v=1.16.1&c=test&f=json&u=alice&s=abc123&t=00"),
        // mauvais mot de passe (token calculé avec un autre secret)
        format!(
            "{hub}/rest/ping.view?v=1.16.1&c=test&f=json&u=alice&s=abc123&t={}",
            md5_hex("wrong-passabc123")
        ),
        // apiKey inconnue
        format!("{hub}/rest/ping.view?v=1.16.1&c=test&f=json&apiKey=nope"),
        // utilisateur inconnu
        format!(
            "{hub}/rest/ping.view?v=1.16.1&c=test&f=json&u=mallory&s=abc123&t={}",
            md5_hex("mallory-passabc123")
        ),
    ];
    for url in &bad_urls {
        let resp = http.get(url).send().await.unwrap();
        assert_eq!(resp.status(), 401, "401 attendu pour {url}");
        let body: Value = resp.json().await.unwrap();
        assert_eq!(body["subsonic-response"]["status"], "failed", "{url}");
        assert_eq!(
            body["subsonic-response"]["error"]["code"], 40,
            "code Subsonic 40 pour {url}"
        );
    }
}

/// Issue #35 : un token legacy valide ou une apiKey valide authentifie le
/// client sur la facade (y compris `search3` et `stream`).
#[tokio::test]
async fn facade_accepts_valid_token_and_api_key() {
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Direct).await;
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();

    // Token legacy valide (alice).
    let body = get_json(
        &http,
        &format!(
            "{hub}/rest/ping.view?v=1.16.1&c=test&f=json&{}",
            auth_q("alice", ALICE_PASS)
        ),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");

    // apiKey valide (carol, extension OpenSubsonic).
    let body = get_json(
        &http,
        &format!("{hub}/rest/ping.view?v=1.16.1&c=test&f=json&apiKey={CAROL_API_KEY}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");

    // search3 authentifié fonctionne (bob).
    let body = get_json(
        &http,
        &format!(
            "{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{}",
            auth_q("bob", BOB_PASS)
        ),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap();
    assert_eq!(songs.len(), 1);
}

/// Config : la facade exige au moins un utilisateur déclaré ([[users]]),
/// avec un credential et un nom valide (sans '.' — payload du jeton HMAC).
#[tokio::test]
async fn config_requires_valid_users() {
    let dir = std::env::temp_dir();
    let base = r#"
listen_addr = "127.0.0.1:0"
database_url = "sqlite://test.db?mode=rwc"
manifest_signing_key = "hex:0000000000000000000000000000000000000000000000000000000000000000"
stream_token_secret = "hex:1111111111111111111111111111111111111111111111111111111111111111"
stream_token_ttl_secs = 300
scan_interval_secs = 3600
allow_nested = false

[[members]]
id = "nas"
url = "http://127.0.0.1:4599"
transport = "direct"
service_user = "subnet"
password = "x"
"#;
    let cases = [
        ("aucun [[users]]", base.to_string(), "utilisateur"),
        (
            "user sans credential",
            format!("{base}\n[[users]]\nname = \"alice\"\n"),
            "credential",
        ),
        (
            "nom avec '.' (payload jeton HMAC)",
            format!("{base}\n[[users]]\nname = \"a.b\"\npassword = \"x\"\n"),
            "invalide",
        ),
    ];
    for (i, (label, content, needle)) in cases.iter().enumerate() {
        let path = dir.join(format!(
            "subnet-users-test-{}-{}.toml",
            std::process::id(),
            i
        ));
        std::fs::write(&path, content).unwrap();
        let err = Config::load(&path).expect_err(label);
        assert!(err.to_string().contains(needle), "{label}: {err}");
        std::fs::remove_file(&path).ok();
    }
}

/// Issue #36 (N1) : l'apiKey du compte de service ne doit jamais apparaître
/// dans une erreur reqwest — l'URL (query comprise) est retirée à la
/// conversion (`without_url`), donc ni les logs ni une réponse client ne
/// peuvent la fuiter. Cible : 127.0.0.1:9 (port fermé), aucun membre réel.
#[tokio::test]
async fn client_error_never_contains_url_or_api_key() {
    use subnet::client::auth::Auth;
    use subnet::client::OpenSubsonicClient;

    let client = OpenSubsonicClient::new("http://127.0.0.1:9", Auth::api_key("SECRET-SERVICE-KEY"));
    let err = client
        .fetch_binary("getCoverArt", &[("id", "al-1".to_string())], None)
        .await
        .expect_err("port 9 fermé → erreur transport");
    let msg = err.to_string();
    assert!(
        !msg.contains("SECRET-SERVICE-KEY"),
        "l'apiKey fuit dans l'erreur: {msg}"
    );
    assert!(
        !msg.contains("apiKey"),
        "la query fuit dans l'erreur: {msg}"
    );
    assert!(
        !msg.contains("127.0.0.1:9"),
        "l'URL fuit dans l'erreur: {msg}"
    );
}

/// Issue #36 (N1), de bout en bout : membre injoignable (relay) → la 502
/// renvoyée au client est générique et ne contient ni l'apiKey du compte de
/// service, ni l'URL interne, ni aucun détail de l'erreur amont.
#[tokio::test]
async fn facade_error_response_does_not_leak_service_credentials() {
    let mut cfg = test_config("http://127.0.0.1:9", Transport::Relay);
    // Membre OpenSubsonic avec apiKey : c'est cette clé qu'il ne faut pas fuiter.
    cfg.members[0].api_key = Some("SECRET-SERVICE-KEY".to_string());
    cfg.members[0].password = None;
    let state = AppState::build(cfg).await.expect("build du Hub");
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    let resp = http
        .get(format!(
            "{hub}/rest/stream?id=nas.so-1&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 502, "membre injoignable → 502");
    let body = resp.text().await.unwrap();
    assert!(
        !body.contains("SECRET-SERVICE-KEY"),
        "l'apiKey fuit dans la réponse 502: {body}"
    );
    assert!(
        !body.contains("apiKey"),
        "la query fuit dans la réponse: {body}"
    );
    assert!(
        !body.contains("127.0.0.1:9"),
        "l'URL interne fuit dans la réponse: {body}"
    );
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["subsonic-response"]["status"], "failed");
    assert_eq!(v["subsonic-response"]["error"]["code"], 0);
    assert_eq!(
        v["subsonic-response"]["error"]["message"], "erreur interne du Hub",
        "message générique attendu, pas le détail interne"
    );
}

/// Issue #37 (N2) : validation anti-SSRF des `member.url` à la config —
/// https accepté, http uniquement en local, link-local/multicast refusés,
/// schémas exotiques refusés.
#[tokio::test]
async fn config_member_url_is_validated_against_ssrf() {
    let dir = std::env::temp_dir();
    let base = |url: &str| {
        format!(
            r#"
listen_addr = "127.0.0.1:0"
database_url = "sqlite://test.db?mode=rwc"
manifest_signing_key = "hex:0000000000000000000000000000000000000000000000000000000000000000"
stream_token_secret = "hex:1111111111111111111111111111111111111111111111111111111111111111"
stream_token_ttl_secs = 300
scan_interval_secs = 3600
allow_nested = false

[[users]]
name = "alice"
password = "x"

[[members]]
id = "m"
url = "{url}"
transport = "direct"
service_user = "subnet"
password = "x"
"#
        )
    };
    let refused = [
        "http://example.com:4040",         // http vers hôte public
        "http://169.254.169.254/latest",   // métadonnées cloud en http
        "https://169.254.169.254/latest",  // idem en https : toujours refusé
        "http://[fe80::1]:4040",           // link-local v6
        "http://0.0.0.0:4040",             // non spécifiée
        "ftp://127.0.0.1:4040",            // schéma refusé
        "http://192.168.1.10.nip.io:4040", // hostname public malgré IP privée en littéral
    ];
    for (i, url) in refused.iter().enumerate() {
        let path = dir.join(format!("subnet-url-{}-{}.toml", std::process::id(), i));
        std::fs::write(&path, base(url)).unwrap();
        let err = Config::load(&path).expect_err(&format!("{url} doit être refusée"));
        assert!(err.to_string().contains("membre 'm'"), "{url}: {err}");
        std::fs::remove_file(&path).ok();
    }
    let accepted = [
        "https://nd.example.tld",
        "http://127.0.0.1:4599",    // loopback (tests / stub local)
        "http://192.168.1.10:4040", // RFC1918 (NAS en LAN)
        "http://nas.local:4040",    // mDNS
    ];
    for (i, url) in accepted.iter().enumerate() {
        let path = dir.join(format!("subnet-url-ok-{}-{}.toml", std::process::id(), i));
        std::fs::write(&path, base(url)).unwrap();
        Config::load(&path).unwrap_or_else(|e| panic!("{url} doit être acceptée: {e}"));
        std::fs::remove_file(&path).ok();
    }
}

/// Helper de confort : construit une entrée d'index (évite la répétition).
fn entry(member: &str, local: &str) -> IndexEntry {
    IndexEntry {
        mbid: None,
        member: MemberId(member.into()),
        local_id: LocalId(local.into()),
        title: "T".into(),
        artist: "A".into(),
        album: "Al".into(),
        year: None,
        match_status: MatchStatus::Heuristic,
    }
}
