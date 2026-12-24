//! Helpers communs aux tests d'intégration (`a5_subsonic_member`,
//! `b2_capabilities`, `b3_health`) : stub Subsonic, manifeste signé de test,
//! config TOML, serveur de facade en test, client HTTP.
//!
//! Partagé via `mod common;` dans chaque suite de test — évite la duplication
//! de helpers entre fichiers (remontée SonarCloud « duplicated lines »).

#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::Value;

use subnet::app::AppState;
use subnet::client::auth::md5_hex;
use subnet::config::{Config, UserConfig};
use subnet::registry::manifest::{CredentialRef, ManifestBody, ManifestMember, SignedManifest};

/// Mot de passe du compte de service du stub (aussi son apiKey en mode
/// OpenSubsonic).
pub const STUB_PASSWORD: &str = "stub-password";
/// Salt fixe pour des tokens reproductibles dans les tests.
pub const AUTH_SALT: &str = "abc123";
/// Mot de passe de l'utilisateur facade `alice`.
pub const ALICE_PASS: &str = "alice-pass";
/// Secret HMAC du manifeste de test (32 octets = "11" x 32 en hex).
pub const MANIFEST_SECRET_HEX: &str =
    "1111111111111111111111111111111111111111111111111111111111111111";

/// Query d'auth facade pour un utilisateur au mot de passe :
/// `u`/`s`/`t` avec `t = md5hex(password + s)`.
pub fn auth_q(user: &str, pass: &str) -> String {
    format!(
        "u={user}&s={AUTH_SALT}&t={}",
        md5_hex(format!("{pass}{AUTH_SALT}"))
    )
}

/// URL SQLite temporaire unique (fichier en tmp, mode rwc).
pub fn temp_db_url(tag: &str) -> String {
    static N: AtomicUsize = AtomicUsize::new(0);
    let mut p = std::env::temp_dir();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    p.push(format!(
        "subnet-test-{tag}-{}-{}-{nanos}.db",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    format!("sqlite://{}?mode=rwc", p.display())
}

/// Membre de manifeste de test (transport relay — en v1 le mode `direct`
/// est refusé au chargement, issue #58 — compte de service "subnet").
pub fn manifest_member(id: &str, url: &str, credential: CredentialRef) -> ManifestMember {
    manifest_member_transport(
        id,
        url,
        subnet::registry::member::Transport::Relay,
        credential,
    )
}

/// Membre de manifeste de test avec transport explicite (`direct`/`relay`).
pub fn manifest_member_transport(
    id: &str,
    url: &str,
    transport: subnet::registry::member::Transport,
    credential: CredentialRef,
) -> ManifestMember {
    ManifestMember {
        id: id.to_string(),
        url: url.to_string(),
        transport,
        service_user: "subnet".to_string(),
        contact: None,
        credential,
        notify: None,
    }
}

/// Credential `apiKey` de test, résolu depuis `env` (le stub accepte
/// `apiKey == STUB_PASSWORD` en mode OpenSubsonic).
pub fn open_credential(env: &str) -> CredentialRef {
    std::env::set_var(env, STUB_PASSWORD);
    CredentialRef::ApiKey {
        env: env.to_string(),
    }
}

/// Credential `password` de test (auth token legacy), résolu depuis `env`.
pub fn pure_credential(env: &str) -> CredentialRef {
    std::env::set_var(env, STUB_PASSWORD);
    CredentialRef::Password {
        env: env.to_string(),
    }
}

/// Écrit un manifeste de cluster v1 signé (HMAC) temporaire avec les membres
/// donnés, retourne son chemin.
pub fn write_signed_manifest(members: Vec<ManifestMember>) -> String {
    let body = ManifestBody {
        version: 1,
        cluster: "test".to_string(),
        allow_nested: false,
        members,
    };
    let secret = hex::decode(MANIFEST_SECRET_HEX).unwrap();
    let signed = SignedManifest::sign(&body, &secret).expect("sign");
    static N: AtomicUsize = AtomicUsize::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "subnet-test-manifest-{}-{}-{nanos}.json",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, serde_json::to_string_pretty(&signed).unwrap()).unwrap();
    path.display().to_string()
}

/// Config de test complète : un utilisateur facade `alice`, timeouts courts.
pub fn test_config(manifest_path: String, db_tag: &str, health_check_interval_secs: u64) -> Config {
    Config {
        listen_addr: "127.0.0.1:0".to_string(),
        database_url: temp_db_url(db_tag),
        manifest_path,
        manifest_hmac_secret: format!("hex:{MANIFEST_SECRET_HEX}"),
        stream_token_secret: format!("hex:{}", "11".repeat(32)),
        stream_token_ttl_secs: 300,
        scan_interval_secs: 3600,
        health_check_interval_secs,
        member_request_timeout_secs: 5,
        shared_lists: subnet::config::default_shared_lists(),
        mediatheque_url: None,
        users: vec![UserConfig {
            name: "alice".to_string(),
            password: Some(ALICE_PASS.to_string()),
            api_key: None,
            home_member: None,
            home_user: None,
            home_credential: None,
            admin: false,
        }],
        source_policy: Vec::new(),
    }
}

/// Config de test directement depuis une liste de membres (manifeste signé
/// écrit en tmp).
pub fn config_with_members(
    members: Vec<ManifestMember>,
    db_tag: &str,
    health_check_interval_secs: u64,
) -> Config {
    test_config(
        write_signed_manifest(members),
        db_tag,
        health_check_interval_secs,
    )
}

/// Construit l'`AppState` (Hub) depuis une config.
pub async fn build_state(config: Config) -> AppState {
    AppState::build(config).await.expect("build du Hub")
}

/// Stub Subsonic sur port aléatoire : `open_subsonic=true` annonce des
/// extensions + auth apiKey, `false` = Subsonic pur (noyau 1.13+).
pub async fn spawn_stub(open_subsonic: bool) -> (String, Arc<subnet_stub::StubState>) {
    subnet_stub::spawn_with(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        STUB_PASSWORD,
        open_subsonic,
    )
    .await
}

/// Lance la facade du Hub sur un port aléatoire, retourne son URL de base.
pub async fn spawn_hub(state: AppState) -> String {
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

/// Client HTTP qui ne suit aucune redirection (comme le client du Hub).
pub fn http_no_redirect() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

/// GET JSON en assertant un 200.
pub async fn get_json(http: &reqwest::Client, url: &str) -> Value {
    let (status, body) = get_json_status(http, url).await;
    assert_eq!(status, 200, "{url}");
    body
}

/// GET JSON en retournant (status HTTP, body).
pub async fn get_json_status(http: &reqwest::Client, url: &str) -> (u16, Value) {
    let resp = http.get(url).send().await.unwrap();
    let status = resp.status().as_u16();
    let body = resp.json().await.unwrap();
    (status, body)
}

/// Attend qu'une condition devienne vraie (poll 100 ms, timeout 5 s).
pub async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
    for _ in 0..50 {
        if cond() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("timeout en attendant : {what}");
}

/// POST `/notify?{query}` sur le hub de test, retourne (status HTTP, body JSON).
pub async fn post_notify(hub: &str, query: &str) -> (u16, Value) {
    let http = reqwest::Client::new();
    let resp = http
        .post(format!("{hub}/notify?{query}"))
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    let body = resp.json().await.unwrap();
    (status, body)
}

// --- Helpers de construction de Hub de test (évite la duplication entre
// --- suites : chaque suite `mod common;` embarque ces helpers) ---

/// Query d'auth facade de l'utilisateur `alice` de test.
pub fn alice_auth() -> String {
    auth_q("alice", ALICE_PASS)
}

/// URL de test d'un endpoint `.view` de la facade, authentifié alice :
/// `{hub}/rest/{endpoint}.view?{query}&v=1.16.1&c=test&f=json&{auth}`.
pub fn rest(hub: &str, endpoint: &str, query: &str) -> String {
    rest_as(hub, endpoint, query, &alice_auth())
}

/// Idem avec un auth explicite (autre utilisateur que alice).
pub fn rest_as(hub: &str, endpoint: &str, query: &str, auth: &str) -> String {
    format!("{hub}/rest/{endpoint}.view?{query}&v=1.16.1&c=test&f=json&{auth}")
}

/// Hub lancé sur port aléatoire + santé rafraîchie (PAS de scan) :
/// retourne (url_hub, state).
pub async fn hub_fresh(members: Vec<ManifestMember>, tag: &str) -> (String, AppState) {
    hub_from_config(config_with_members(members, tag, 30)).await
}

/// Hub lancé depuis une config + santé rafraîchie (PAS de scan).
pub async fn hub_from_config(cfg: Config) -> (String, AppState) {
    let state = build_state(cfg).await;
    state.registry.refresh_health(&state.store).await;
    let hub = spawn_hub(state.clone()).await;
    (hub, state)
}

/// Hub lancé + santé rafraîchie + **index rempli** (scan complet) :
/// retourne (url_hub, state).
pub async fn hub_scanned(members: Vec<ManifestMember>, tag: &str) -> (String, AppState) {
    let (hub, state) = hub_fresh(members, tag).await;
    state.scan_now().await.expect("scan initial");
    (hub, state)
}

/// Deux stubs Subsonic purs (m1, m2) + leurs déclarations de manifeste
/// (credential password résolu via `env_a`/`env_b`).
pub async fn two_pure_stub_members(
    env_a: &str,
    env_b: &str,
) -> (
    Vec<ManifestMember>,
    Vec<std::sync::Arc<subnet_stub::StubState>>,
) {
    let (url_a, stub_a) = spawn_stub(false).await;
    let (url_b, stub_b) = spawn_stub(false).await;
    let members = vec![
        manifest_member("m1", &url_a, pure_credential(env_a)),
        manifest_member("m2", &url_b, pure_credential(env_b)),
    ];
    (members, vec![stub_a, stub_b])
}

/// Hub à **2 stubs Subsonic purs** (m1, m2, même catalogue en dur), index
/// rempli (scan), facade lancée : retourne (url_hub, state, stubs).
pub async fn hub_2_pure_stubs_scanned(
    env_a: &str,
    env_b: &str,
    tag: &str,
) -> (
    String,
    AppState,
    Vec<std::sync::Arc<subnet_stub::StubState>>,
) {
    let (members, stubs) = two_pure_stub_members(env_a, env_b).await;
    let (hub, state) = hub_scanned(members, tag).await;
    (hub, state, stubs)
}

/// Hub hétérogène {open (OpenSubsonic, direct), pur (Subsonic pur,
/// transport donné)}, index rempli (scan), facade lancée :
/// retourne (url_hub, state, stub_open, stub_pur).
#[allow(clippy::type_complexity)]
pub async fn hub_open_pur_scanned(
    env_open: &str,
    env_pur: &str,
    transport_pur: subnet::registry::member::Transport,
    tag: &str,
) -> (
    String,
    AppState,
    std::sync::Arc<subnet_stub::StubState>,
    std::sync::Arc<subnet_stub::StubState>,
) {
    let (members, stub_open, stub_pur) =
        open_pur_stub_members(env_open, env_pur, transport_pur).await;
    let (hub, state) = hub_scanned(members, tag).await;
    (hub, state, stub_open, stub_pur)
}

/// Un stub OpenSubsonic (membre `open`, apiKey) + un stub Subsonic pur
/// (membre `pur`, password, transport donné) + leurs déclarations.
pub async fn open_pur_stub_members(
    env_open: &str,
    env_pur: &str,
    transport_pur: subnet::registry::member::Transport,
) -> (
    Vec<ManifestMember>,
    std::sync::Arc<subnet_stub::StubState>,
    std::sync::Arc<subnet_stub::StubState>,
) {
    let (url_open, stub_open) = spawn_stub(true).await;
    let (url_pur, stub_pur) = spawn_stub(false).await;
    let members = vec![
        manifest_member_transport(
            "open",
            &url_open,
            subnet::registry::member::Transport::Relay,
            open_credential(env_open),
        ),
        manifest_member_transport("pur", &url_pur, transport_pur, pure_credential(env_pur)),
    ];
    (members, stub_open, stub_pur)
}

// --- Bibliothèques de rattachement (ADR 0005) ---

/// apiKeys **facade** des utilisateurs de test (ce que le client envoie au Hub).
pub const ALICE_KEY: &str = "alice-facade-key";
pub const BOB_KEY: &str = "bob-facade-key";
pub const CAROL_KEY: &str = "carol-facade-key";
/// Credentials délégués : alice sur m1, bob sur m2 (jamais envoyés par le client).
pub const ALICE_ON_M1: &str = "alice-delegue-m1";
pub const BOB_ON_M2: &str = "bob-delegue-m2";

/// Hub à deux bibliothèques de rattachement, index scanné.
pub struct HomesHub {
    pub hub: String,
    pub state: AppState,
    pub m1: Arc<subnet_stub::StubState>,
    pub m2: Arc<subnet_stub::StubState>,
}

impl HomesHub {
    /// URL d'un endpoint de la facade, authentifié par l'apiKey facade `key`.
    pub fn url(&self, key: &str, endpoint: &str, query: &str) -> String {
        rest_as(&self.hub, endpoint, query, &format!("apiKey={key}"))
    }

    /// Appel attendu `ok` ; retourne le corps.
    pub async fn ok(&self, key: &str, endpoint: &str, query: &str) -> Value {
        let body = get_json(&http_no_redirect(), &self.url(key, endpoint, query)).await;
        assert_eq!(body["subsonic-response"]["status"], "ok", "{body}");
        body
    }
}

fn homes_user(name: &str, key: &str, home: Option<(&str, &str)>) -> UserConfig {
    UserConfig {
        name: name.to_string(),
        password: None,
        api_key: Some(key.to_string()),
        home_member: home.map(|(m, _)| m.to_string()),
        home_user: None,
        home_credential: home.map(|(_, env)| CredentialRef::ApiKey {
            env: env.to_string(),
        }),
        admin: false,
    }
}

/// Deux membres OpenSubsonic au même catalogue ; m2 a en plus l'album
/// `al-solo` (morceaux `so-al-solo-0/1`), absent de m1. alice est rattachée
/// à m1, bob à m2, carol n'a pas de bibliothèque. Index scanné.
pub async fn hub_homes(tag: &str) -> HomesHub {
    const ENV_ALICE: &str = "SUBNET_HOMES_ALICE_M1";
    const ENV_BOB: &str = "SUBNET_HOMES_BOB_M2";
    let (url1, m1) = spawn_stub(true).await;
    let (url2, m2) = spawn_stub(true).await;
    m1.accept_api_key(ALICE_ON_M1);
    m2.accept_api_key(BOB_ON_M2);
    m2.add_album("al-solo", "Solo", "ar-solo", 2022, 2);
    std::env::set_var(ENV_ALICE, ALICE_ON_M1);
    std::env::set_var(ENV_BOB, BOB_ON_M2);
    let mut cfg = config_with_members(
        vec![
            manifest_member("m1", &url1, open_credential("SUBNET_HOMES_SVC_M1")),
            manifest_member("m2", &url2, open_credential("SUBNET_HOMES_SVC_M2")),
        ],
        tag,
        30,
    );
    cfg.users = vec![
        homes_user("alice", ALICE_KEY, Some(("m1", ENV_ALICE))),
        homes_user("bob", BOB_KEY, Some(("m2", ENV_BOB))),
        homes_user("carol", CAROL_KEY, None),
    ];
    let (hub, state) = hub_from_config(cfg).await;
    state.scan_now().await.expect("scan initial");
    HomesHub { hub, state, m1, m2 }
}

/// Requêtes d'état utilisateur reçues par un stub pour `endpoint`.
pub fn user_calls_to(stub: &subnet_stub::StubState, endpoint: &str) -> Vec<Vec<(String, String)>> {
    stub.user_calls()
        .into_iter()
        .filter(|(ep, _)| ep == endpoint)
        .map(|(_, p)| p)
        .collect()
}

/// Valeurs d'un paramètre (répété ou non), dans l'ordre.
pub fn values_of(params: &[(String, String)], key: &str) -> Vec<String> {
    params
        .iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
        .collect()
}

/// alice (bibliothèque m1, down) : `endpoint?query` → 503 code 0, sans
/// aucun appel `endpoint` à un membre (jamais de repli, ADR 0005 §6).
pub async fn assert_refus_bibliotheque_down(tag: &str, endpoint: &str, query: &str) {
    let h = hub_homes(tag).await;
    h.m1.fail_ping.store(true, Ordering::SeqCst);
    h.state.registry.refresh_health(&h.state.store).await;
    let (status, body) =
        get_json_status(&http_no_redirect(), &h.url(ALICE_KEY, endpoint, query)).await;
    assert_eq!(status, 503, "{body}");
    assert_eq!(body["subsonic-response"]["error"]["code"], 0);
    assert_aucun_appel(&h, endpoint);
}

/// carol (sans bibliothèque) : `endpoint?query` → 403 code 50 (ADR 0005 §7).
pub async fn assert_refus_sans_bibliotheque(h: &HomesHub, endpoint: &str, query: &str) {
    let (status, body) =
        get_json_status(&http_no_redirect(), &h.url(CAROL_KEY, endpoint, query)).await;
    assert_eq!(status, 403, "{body}");
    assert_eq!(body["subsonic-response"]["error"]["code"], 50);
    assert_aucun_appel(h, endpoint);
}

/// alice : `endpoint?query` porte un contenu hors bibliothèque → requête
/// entière refusée, 404 code 70, sans aucun appel (ADR 0005 §4).
pub async fn assert_refus_hors_bibliotheque(h: &HomesHub, endpoint: &str, query: &str) {
    let (status, body) =
        get_json_status(&http_no_redirect(), &h.url(ALICE_KEY, endpoint, query)).await;
    assert_eq!(status, 404, "{body}");
    assert_eq!(body["subsonic-response"]["error"]["code"], 70);
    assert_aucun_appel(h, endpoint);
}

fn assert_aucun_appel(h: &HomesHub, endpoint: &str) {
    for stub in [&h.m1, &h.m2] {
        assert!(
            user_calls_to(stub, endpoint).is_empty(),
            "{endpoint} ne doit atteindre aucun membre"
        );
    }
}

// --- CLI de bout en bout (binaire `subnet` via CARGO_BIN_EXE_subnet) ---

/// Chemin de fichier temporaire unique (tag + pid + compteur + nanos).
pub fn temp_path(tag: &str) -> std::path::PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "subnet-{tag}-{}-{}-{nanos}.tmp",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ))
}

/// Écrit une config TOML de test pour la CLI (binaire `subnet`) : manifeste
/// signé et base SQLite pointés vers des chemins temporaires.
pub fn write_cli_config(manifest_path: &str, db_url: &str, tag: &str) -> std::path::PathBuf {
    let path = temp_path(tag);
    std::fs::write(
        &path,
        format!(
            r#"
listen_addr = "127.0.0.1:0"
database_url = "{db_url}"
manifest_path = "{manifest_path}"
manifest_hmac_secret = "hex:{MANIFEST_SECRET_HEX}"
stream_token_secret = "hex:{MANIFEST_SECRET_HEX}"
stream_token_ttl_secs = 300
scan_interval_secs = 3600

[[users]]
name = "alice"
password = "alice-pass"
"#
        ),
    )
    .unwrap();
    path
}

/// Lance `subnet --config <cfg> <args...>` (bloquant, timeout 30 s) et retourne
/// (code, stdout, stderr) — tests CLI de bout en bout.
pub async fn run_cli(config: &std::path::Path, args: &[&str]) -> (Option<i32>, String, String) {
    run_cli_env(config, args, &[]).await
}

/// Idem [`run_cli`] avec des variables d'environnement supplémentaires
/// passées au sous-processus (ex. `SUBNET_LOG_FORMAT`, `RUST_LOG`).
pub async fn run_cli_env(
    config: &std::path::Path,
    args: &[&str],
    envs: &[(&str, &str)],
) -> (Option<i32>, String, String) {
    let cfg = config.to_path_buf();
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    let envs: Vec<(String, String)> = envs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        tokio::task::spawn_blocking(move || {
            let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_subnet"));
            cmd.arg("--config").arg(cfg).args(&args);
            for (k, v) in &envs {
                cmd.env(k, v);
            }
            let out = cmd.output().expect("lancement du binaire subnet");
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
            )
        }),
    )
    .await
    .expect("timeout 30 s dépassé pour le binaire subnet")
    .expect("tâche spawn_blocking du binaire subnet")
}

/// `openSubsonicExtensions` annoncées sans aucune extension de membre : celles
/// que le Hub sert lui-même.
pub fn hub_extensions() -> Value {
    serde_json::json!([
        { "name": "apiKeyAuthentication", "versions": [1] },
        { "name": "formPost", "versions": [1] },
    ])
}
