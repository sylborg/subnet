//! Tests de l'issue #18 (E1) — redirection **302 signée** de `stream`/`download`.
//!
//! Critères d'acceptation couverts :
//! - jeton HMAC signé, **TTL court**, scope **contenu + utilisateur** ;
//! - **aucun credential de l'utilisateur final** dans l'URL de redirection
//!   (seul l'auth du compte de service du membre y figure) ;
//! - un **client standard** lit le flux en suivant la 302 ;
//! - `download` se comporte comme `stream` (302 signée aussi).

mod common;

use subnet::app::AppState;
use subnet::client::auth::md5_hex;
use subnet::config::UserConfig;
use subnet::domain::{LocalId, MemberId};
use subnet::stream::token::StreamToken;

use common::{
    alice_auth, auth_q, build_state, http_no_redirect, spawn_hub, ALICE_PASS, AUTH_SALT,
    STUB_PASSWORD,
};

const MEMBER_ID: &str = "nas";
/// apiKey du compte de service du stub (résolu via env, issue #5).
const ENV_NAS_API_KEY: &str = "SUBNET_E1_TEST_NAS_API_KEY";
/// apiKey de l'utilisateur facade `carol` : ne doit JAMAIS apparaître dans l'URL.
const CAROL_API_KEY: &str = "carol-api-key";
/// Secret HMAC des jetons de flux du test config (`hex:"11" x 32`).
const STREAM_SECRET: [u8; 32] = [0x11; 32];
/// TTL configurée dans `common::test_config` (secondes).
const STREAM_TTL_SECS: i64 = 300;

/// Hub à un membre OpenSubsonic (`nas`, apiKey) + 2 utilisateurs facade
/// (alice en token legacy, carol en apiKey), santé rafraîchie (membre up).
async fn hub_one_open_member() -> (String, String, AppState) {
    let (stub_url, _stub) = common::spawn_stub(true).await;
    let mut cfg = common::config_with_members(
        vec![common::manifest_member(
            MEMBER_ID,
            &stub_url,
            common::open_credential(ENV_NAS_API_KEY),
        )],
        "e1",
        30,
    );
    cfg.users.push(UserConfig {
        name: "carol".to_string(),
        password: None,
        api_key: Some(CAROL_API_KEY.to_string()),
    });
    let state = build_state(cfg).await;
    state.registry.refresh_health(&state.store).await;
    let hub = spawn_hub(state.clone()).await;
    (hub, stub_url, state)
}

/// Extrait et vérifie le `subnetToken` d'une URL de redirection :
/// signature HMAC valide, scope membre.contenu.utilisateur, TTL court.
fn verify_signed_token(location: &str, user: &str) -> StreamToken {
    let raw = location
        .split("subnetToken=")
        .nth(1)
        .expect("subnetToken présent dans l'URL")
        .split('&')
        .next()
        .unwrap()
        .to_string();
    let token = StreamToken::verify(&raw, &STREAM_SECRET).expect("jeton HMAC valide");
    assert_eq!(token.member, MemberId(MEMBER_ID.into()));
    assert_eq!(token.content_id, LocalId("so-1".into()));
    assert_eq!(
        token.user.0, user,
        "scope utilisateur = l'utilisateur authentifié"
    );
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let ttl = token.exp.unix_timestamp() - now;
    assert!(
        (1..=STREAM_TTL_SECS).contains(&ttl),
        "TTL court : 0 < ttl <= {STREAM_TTL_SECS}s (lu: {ttl}s)"
    );
    token
}

/// Critères : `stream` renvoie une **302** vers le membre avec un jeton HMAC
/// signé (scope contenu+utilisateur, TTL court) ; l'URL n'embarque que l'auth
/// du **compte de service** (apiKey du membre), jamais celle de l'utilisateur.
#[tokio::test]
async fn stream_302_signee_jeton_scoped_ttl_court_sans_credential_user() {
    let (hub, stub_url, _state) = hub_one_open_member().await;
    let http = http_no_redirect();

    // Requête authentifiée par l'apiKey de l'utilisateur carol.
    let resp = http
        .get(format!(
            "{hub}/rest/stream?id={MEMBER_ID}.so-1&v=1.16.1&c=test&f=json&apiKey={CAROL_API_KEY}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 302, "stream → 302 Found signée");
    let location = resp
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        location.starts_with(&format!("{stub_url}/rest/stream")),
        "Location vers le membre : {location}"
    );
    assert!(
        location.contains("id=so-1"),
        "id local du membre : {location}"
    );

    // Auth embarquée = compte de service du membre (apiKey du stub)…
    assert!(
        location.contains(&format!("apiKey={STUB_PASSWORD}")),
        "auth du compte de service : {location}"
    );
    // …jamais un credential de l'utilisateur final (le nom d'utilisateur
    // dans le jeton scopé signé n'est PAS un credential).
    assert!(
        !location.contains(CAROL_API_KEY),
        "l'apiKey de l'utilisateur fuit dans l'URL : {location}"
    );
    assert!(
        !location.contains("apiKey=carol"),
        "l'apiKey de l'utilisateur fuit dans l'URL : {location}"
    );

    verify_signed_token(&location, "carol");
}

/// Critère « aucun credential utilisateur dans l'URL » avec un auth token
/// legacy : le `t=md5(pass+salt)` de l'utilisateur ne doit pas y figurer.
#[tokio::test]
async fn stream_302_ne_contient_pas_le_token_legacy_de_l_utilisateur() {
    let (hub, _stub_url, _state) = hub_one_open_member().await;
    let http = http_no_redirect();
    let auth = alice_auth();
    let alice_t = md5_hex(format!("{ALICE_PASS}{AUTH_SALT}"));

    let resp = http
        .get(format!(
            "{hub}/rest/stream?id={MEMBER_ID}.so-1&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 302);
    let location = resp
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(
        !location.contains(&format!("t={alice_t}")),
        "le token legacy de l'utilisateur fuit dans l'URL : {location}"
    );
    assert!(
        !location.contains(&format!("s={AUTH_SALT}")),
        "le salt de l'utilisateur fuit dans l'URL : {location}"
    );
    assert!(
        !location.contains(ALICE_PASS),
        "le mot de passe fuit dans l'URL : {location}"
    );
    assert!(
        !location.contains("u=alice"),
        "le user de l'utilisateur fuit dans l'URL : {location}"
    );
    // Le jeton est scopé à l'utilisateur authentifié (alice), pas au compte de service.
    verify_signed_token(&location, "alice");
}

/// Critère : `download` renvoie aussi une 302 signée (les clients appellent
/// `download.view` pour télécharger un morceau).
#[tokio::test]
async fn download_302_signee_comme_stream() {
    let (hub, stub_url, _state) = hub_one_open_member().await;
    let http = http_no_redirect();

    let resp = http
        .get(format!(
            "{hub}/rest/download.view?id={MEMBER_ID}.so-1&v=1.16.1&c=test&f=json&{}",
            auth_q("alice", ALICE_PASS)
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 302, "download → 302 signée comme stream");
    let location = resp
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(location.starts_with(&format!("{stub_url}/rest/stream")));
    assert!(location.contains("subnetToken="), "{location}");
    verify_signed_token(&location, "alice");
}

/// Critère : un **client standard** (qui suit les redirections, comme tout
/// client HTTP par défaut) lit le flux de bout en bout en suivant la 302.
#[tokio::test]
async fn client_standard_suit_la_302_et_lit_le_flux() {
    let (hub, _stub_url, _state) = hub_one_open_member().await;
    // Client HTTP standard : redirections suivies automatiquement.
    let http = reqwest::Client::new();

    let resp = http
        .get(format!(
            "{hub}/rest/stream?id={MEMBER_ID}.so-1&v=1.16.1&c=test&f=json&{}",
            alice_auth()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "le client a suivi la 302 jusqu'au flux");
    assert_eq!(resp.headers().get("content-type").unwrap(), "audio/mpeg");
    let body = resp.bytes().await.unwrap();
    assert_eq!(&body[..], b"SUBSONIC-STUB-AUDIO-so-1");
}
