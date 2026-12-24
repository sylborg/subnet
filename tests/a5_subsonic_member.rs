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
//! - `stream` de bout en bout : relais via le Hub en v1 (issue #58 /
//!   SEC-N5 : aucune 302, le credential du compte de service ne fuit pas) ;
//! - `getAlbumList2` / `getArtists` / `getAlbum` / `getCoverArt` acheminés.

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde_json::{json, Value};

use subnet::app::AppState;
use subnet::client::auth::md5_hex;
use subnet::config::{Config, UserConfig};
use subnet::domain::{ComposedId, LocalId, MemberId, MusicBrainzId};
use subnet::index::{IndexEntry, MatchStatus};
use subnet::registry::manifest::CredentialRef;
use subnet::registry::member::Transport;
use subnet::registry::status::MemberStatus;
use subnet::stream::token::StreamToken;

use common::{
    auth_q, build_state, get_json, http_no_redirect, spawn_hub, ALICE_PASS, AUTH_SALT,
    STUB_PASSWORD,
};

const MEMBER_ID: &str = "nas";

// Utilisateurs du Hub côté facade (issue #35) : token legacy ou apiKey.
const BOB_PASS: &str = "bob-pass";
const CAROL_API_KEY: &str = "carol-api-key";
/// Variables d'environnement des credentials de membre de test (issue #5 :
/// aucun credential en clair, le manifeste ne porte que des références env).
const ENV_NAS_PASSWORD: &str = "SUBNET_A5_TEST_NAS_PASSWORD";
const ENV_NAS_API_KEY: &str = "SUBNET_A5_TEST_NAS_API_KEY";

/// Config de test avec un membre unique (id `nas`) et 3 utilisateurs facade.
fn test_config_with(member_url: &str, transport: Transport, credential: CredentialRef) -> Config {
    let mut cfg = common::config_with_members(
        vec![common::manifest_member_transport(
            MEMBER_ID, member_url, transport, credential,
        )],
        "a5",
        30,
    );
    cfg.member_request_timeout_secs = 120;
    cfg.users = vec![
        UserConfig {
            name: "alice".to_string(),
            password: Some(ALICE_PASS.to_string()),
            api_key: None,
            home_member: None,
            home_user: None,
            home_credential: None,
            admin: false,
        },
        UserConfig {
            name: "bob".to_string(),
            password: Some(BOB_PASS.to_string()),
            api_key: None,
            home_member: None,
            home_user: None,
            home_credential: None,
            admin: false,
        },
        UserConfig {
            name: "carol".to_string(),
            password: None,
            api_key: Some(CAROL_API_KEY.to_string()),
            home_member: None,
            home_user: None,
            home_credential: None,
            admin: false,
        },
    ];
    cfg
}

/// Config de test avec un membre Subsonic pur : pas d'apiKey, auth token legacy
/// via le mot de passe du compte de service (résolu depuis l'env, issue #5).
fn test_config(member_url: &str, transport: Transport) -> Config {
    std::env::set_var(ENV_NAS_PASSWORD, STUB_PASSWORD);
    test_config_with(
        member_url,
        transport,
        CredentialRef::Password {
            env: ENV_NAS_PASSWORD.to_string(),
        },
    )
}

/// Stub + Hub construits, santé rafraîchie (évite de dupliquer le setup dans
/// chaque test).
async fn hub_with_stub(transport: Transport) -> (String, Arc<subnet_stub::StubState>, AppState) {
    let (stub_url, stub) = common::spawn_stub(false).await;
    let state = build_state(test_config(&stub_url, transport)).await;
    state.registry.refresh_health(&state.store).await;
    (stub_url, stub, state)
}

/// Endpoints du noyau Subsonic 1.13+ (plus l'appel de découverte des extensions).
const CORE_ENDPOINTS: [&str; 11] = [
    "ping",
    "getOpenSubsonicExtensions",
    "getArtists",
    "getArtist",
    "getAlbum",
    "getAlbumList",
    "getAlbumList2",
    "search3",
    "getCoverArt",
    // Noyau 1.13+ aussi, acheminés par la facade (page artiste des clients).
    "getArtistInfo2",
    "getTopSongs",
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
    let (_stub_url, stub, state) = hub_with_stub(Transport::Relay).await;

    // Manifeste signé chargé, un seul membre.
    let manifest = state.registry.signed_manifest();
    assert_eq!(manifest.manifest.members.len(), 1);
    assert_eq!(manifest.manifest.members[0].id, MEMBER_ID);
    assert!(!manifest.manifest.allow_nested);

    state.registry.refresh_health(&state.store).await;
    let members = state.registry.members().await;
    assert_eq!(members.len(), 1);
    assert_eq!(
        members[0].status,
        MemberStatus::Degraded,
        "ping OK sans annonce → degraded (noyau 1.13+)"
    );
    assert!(
        members[0].capabilities.is_empty(),
        "Subsonic pur : aucune extension annoncée → mode noyau 1.13+"
    );

    // Scan complet du catalogue.
    state.scan_now().await.expect("scan");
    assert_core_only(&stub.called_endpoints());

    // Index rempli : 5 morceaux, 1 avec MBID (exact), 4 sans MBID (mode dégradé).
    let all = state.store.search("", 100).await.unwrap();
    assert_eq!(
        all.len(),
        9,
        "tout le catalogue du stub est indexé (5 morceaux + 2 albums + 2 artistes)"
    );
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
        degraded, 6,
        "entrées sans MBID tracées mode dégradé (heuristique) : 4 morceaux + album al-2 + artiste ar-2"
    );
    assert_eq!(exact, 3, "so-1, al-1 et ar-1 ont un MBID");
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
    let (_stub_url, stub, state) = hub_with_stub(Transport::Relay).await;
    state.scan_now().await.unwrap();
    let before = state.store.count().await.unwrap();
    assert_eq!(before, 9);

    // Panne simulée du membre.
    stub.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let members = state.registry.members().await;
    assert_eq!(
        members[0].status,
        MemberStatus::Down,
        "ping KO → down, esquivé"
    );
    assert!(members[0].capabilities.is_empty());

    // Requête via la facade : search3 est servi depuis l'index (issue #15 /
    // D3) — le membre down est exclu (filtre dur), la réponse reste `ok`
    // avec une liste vide, et aucun appel ne lui est adressé.
    let calls_avant = stub.called_endpoints().len();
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
    assert_eq!(resp.status(), 200);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["searchResult3"]["song"],
        json!([]),
        "groupe présent uniquement sur le membre down : sauté"
    );
    assert_eq!(
        stub.called_endpoints().len(),
        calls_avant,
        "membre down esquivé : aucun appel ne lui est adressé"
    );

    // Le scan saute le membre dégradé : l'index n'est pas vidé.
    state.scan_now().await.unwrap();
    assert_eq!(
        state.store.count().await.unwrap(),
        9,
        "pas de rescan du membre KO"
    );

    // Retour à la normale.
    stub.fail_ping.store(false, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    assert_eq!(
        state.registry.members().await[0].status,
        MemberStatus::Degraded
    );
}

/// Critères : `search3` via la facade renvoie les résultats du membre Subsonic
/// avec IDs composés, sans MBID requis ; `getArtists` / `getAlbumList2` /
/// `getAlbum` / `getCoverArt` acheminés vers le membre.
#[tokio::test]
async fn facade_serves_subsonic_member_with_composed_ids() {
    let (_stub_url, stub, state) = hub_with_stub(Transport::Relay).await;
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

    // getOpenSubsonicExtensions : celles du Hub seules (aucune côté membre).
    let body = get_json(
        &http,
        &format!("{hub}/rest/getOpenSubsonicExtensions.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(
        body["subsonic-response"]["openSubsonicExtensions"],
        common::hub_extensions(),
        "Subsonic pur → aucune extension de membre annoncée"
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
    // Servi depuis l'index (issue #14), tri alphabeticalByName : « Album Deux » d'abord.
    assert_eq!(albums[0]["id"], "nas.al-2");
    assert_eq!(albums[0]["artistId"], "nas.ar-2");
    assert_eq!(albums[1]["id"], "nas.al-1");
    assert_eq!(albums[1]["artistId"], "nas.ar-1");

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

    // getCoverArt (id composé) → routé via le routeur de flux (issue #16) :
    // en v1 relais uniquement (issue #58 / SEC-N5) → le Hub renvoie le PNG.
    let resp = http
        .get(format!(
            "{hub}/rest/getCoverArt?id=nas.al-1&size=300&v=1.16.1&c=test&f=json&{auth}"
        ))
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

    // Aucun appel hors noyau vers le membre.
    assert_core_only(&stub.called_endpoints());
}

/// Critères : `stream` de bout en bout — en v1 **relais uniquement** (issue
/// #58 / SEC-N5) : aucune 302 n'est émise (elle embarquerait le credential du
/// compte de service dans l'URL), le Hub relaye le flux lui-même et le
/// client obtient le binaire. Le jeton HMAC (`StreamToken`, issue #18) reste
/// testé unitairement plus bas (réservé à la 302 du futur, quand un membre
/// saura le vérifier côté membre).
#[tokio::test]
async fn stream_relaye_par_le_hub_sans_302() {
    let (_stub_url, stub, state) = hub_with_stub(Transport::Relay).await;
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
    assert_eq!(resp.status(), 200, "relais : pas de 302 en v1 (issue #58)");
    assert!(
        resp.headers().get("location").is_none(),
        "aucune URL de redirection remise au client"
    );
    assert_eq!(resp.headers().get("content-type").unwrap(), "audio/mpeg");
    let body = resp.bytes().await.unwrap();
    assert_eq!(&body[..], b"SUBSONIC-STUB-AUDIO-so-1");

    // Le relais s'authentifie auprès du membre avec le **compte de service** ;
    // le credential du client (alice) n'est jamais transmis au membre.
    let rec = stub.received();
    let stream_call = rec
        .iter()
        .find(|(ep, _)| ep == "stream")
        .expect("stream appelé sur le stub");
    let params = &stream_call.1;
    let alice_t = md5_hex(format!("{ALICE_PASS}{AUTH_SALT}"));
    assert_eq!(params.get("u").map(String::as_str), Some("subnet"));
    assert_ne!(
        params.get("t").map(String::as_str),
        Some(alice_t.as_str()),
        "le token du client ne doit pas être transmis au membre"
    );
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
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Relay).await;
    state.scan_now().await.unwrap();
    let entries = state.store.search("", 100).await.unwrap();
    assert_eq!(entries.len(), 9, "5 morceaux + 2 albums + 2 artistes");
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
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Relay).await;
    state.scan_now().await.unwrap();
    assert_eq!(state.store.count().await.unwrap(), 9);
    // Rescan incrémental (upsert + purge par génération) → toujours 9, pas de doublon.
    state.scan_now().await.unwrap();
    assert_eq!(state.store.count().await.unwrap(), 9);
}

/// Issue #5 (B1) : le credential d'un membre n'est jamais en clair — le
/// manifeste ne porte qu'une référence `env:` ; si la variable d'environnement
/// est absente au chargement, le build du Hub échoue (refus intégral).
#[tokio::test]
async fn build_fails_quand_variable_env_credential_absente() {
    let var = "SUBNET_A5_TEST_CRED_ABSENT";
    std::env::remove_var(var);
    let cfg = test_config_with(
        "http://127.0.0.1:4599",
        Transport::Relay,
        CredentialRef::Password {
            env: var.to_string(),
        },
    );
    let err = AppState::build(cfg)
        .await
        .err()
        .expect("variable d'env du credential absente → build refusé");
    assert!(err.to_string().contains(var), "{err}");
    assert!(
        !err.to_string().contains(STUB_PASSWORD),
        "pas de secret: {err}"
    );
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
    use subnet::index::IndexStore;
    let store = IndexStore::connect_memory().await.unwrap();
    store.migrate().await.unwrap();
    let mut bad = entry("nas", "so-1");
    bad.local_id = LocalId("so.1".into());
    assert!(store.upsert(&bad, "scan-test").await.is_err());
    // L'id composé d'une entrée valide reste round-trip via la base.
    let ok = entry("nas", "so-1");
    store.upsert(&ok, "scan-test").await.unwrap();
    let id: ComposedId = "nas.so-1".parse().unwrap();
    let found = store.find_by_composed(&id).await.unwrap();
    assert_eq!(found.len(), 1);
}

/// Latence artificielle (NAS lent) : le timeout par défaut (120 s) laisse
/// passer, le scan aboutit.
#[tokio::test]
async fn scan_tolerates_latency() {
    let (_stub_url, stub, state) = hub_with_stub(Transport::Relay).await;
    stub.latency_ms.store(50, Ordering::SeqCst);
    state.scan_now().await.unwrap();
    assert_eq!(state.store.count().await.unwrap(), 9);
}

/// La facade refuse proprement un id non composé (pas d'id « nu » accepté).
#[tokio::test]
async fn facade_rejects_bare_local_id() {
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Relay).await;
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
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Relay).await;
    state.scan_now().await.unwrap();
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
    // Servi depuis l'index (issue #14), tri alphabeticalByName.
    assert_eq!(albums[0]["id"], "nas.al-2");
    assert_eq!(albums[1]["id"], "nas.al-1");
}

/// La facade achemine `getArtistInfo2` / `getTopSongs` (noyau Subsonic 1.13+)
/// vers le membre Subsonic pur : la page artiste des clients fonctionne avec
/// un serveur de base Subsonic, IDs composés en retour, et toujours aucun
/// appel hors noyau vers le membre.
#[tokio::test]
async fn facade_achemine_artist_info2_et_top_songs_chez_membre_pur() {
    let (_stub_url, stub, state) = hub_with_stub(Transport::Relay).await;
    state.scan_now().await.unwrap();
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    let body = get_json(
        &http,
        &format!("{hub}/rest/getArtistInfo2.view?id=nas.ar-1&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["artistInfo2"]["similarArtist"][0]["id"],
        "nas.ar-2"
    );

    let body = get_json(
        &http,
        &format!(
            "{hub}/rest/getTopSongs.view?artist=Artiste A&count=2&v=1.16.1&c=test&f=json&{auth}"
        ),
    )
    .await;
    let songs = body["subsonic-response"]["topSongs"]["song"]
        .as_array()
        .unwrap();
    assert_eq!(songs.len(), 2);
    assert!(songs
        .iter()
        .all(|s| s["id"].as_str().unwrap().starts_with("nas.")));

    // Toujours aucun appel hors noyau 1.13+ vers le membre Subsonic pur.
    assert_core_only(&stub.called_endpoints());
}

/// Issue #35 (C1) : la facade exige une authentification sur **tous** les
/// endpoints `/rest/*` — sans credentials, avec `u` seul, ou avec un mauvais
/// token/apiKey → 401 + code Subsonic 40. Le `u` non vérifié ne suffit pas.
#[tokio::test]
async fn facade_rejects_unauthenticated_requests() {
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Relay).await;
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
    let (_stub_url, _stub, state) = hub_with_stub(Transport::Relay).await;
    state.scan_now().await.unwrap(); // search3 servi depuis l'index (issue #15)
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
manifest_path = "manifest.json"
manifest_hmac_secret = "hex:1111111111111111111111111111111111111111111111111111111111111111"
stream_token_secret = "hex:1111111111111111111111111111111111111111111111111111111111111111"
stream_token_ttl_secs = 300
scan_interval_secs = 3600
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
    // Membre OpenSubsonic avec apiKey (résolue depuis l'env, issue #5) :
    // c'est cette clé qu'il ne faut pas fuiter.
    std::env::set_var(ENV_NAS_API_KEY, "SECRET-SERVICE-KEY");
    let cfg = test_config_with(
        "http://127.0.0.1:9",
        Transport::Relay,
        CredentialRef::ApiKey {
            env: ENV_NAS_API_KEY.to_string(),
        },
    );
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

/// Helper de confort : construit une entrée d'index (évite la répétition).
fn entry(member: &str, local: &str) -> IndexEntry {
    IndexEntry {
        kind: subnet::index::EntryKind::Track,
        mbid: None,
        member: MemberId(member.into()),
        local_id: LocalId(local.into()),
        parent_local_id: None,
        title: "T".into(),
        artist: "A".into(),
        album: "Al".into(),
        year: None,
        match_status: MatchStatus::Heuristic,
        entry_key: String::new(),
        score: None,
        media: Default::default(),
    }
}
