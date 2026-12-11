//! Tests dédiés de l'issue #6 (B2) — Découverte des capacités.
//!
//! Couvre les critères d'acceptation :
//! - à la découverte d'un membre (`ping` + `getOpenSubsonicExtensions`), le
//!   **profil de capacités est persisté** en base (`member_profiles`) ;
//! - le profil est **affichable** (`subnet members` → `format_member_profiles`,
//!   testé en unitaire dans `src/registry/profile.rs`) ;
//! - **comportement défini pour un membre sans annonce** (noyau Subsonic
//!   1.13+) : `announced=false`, capacités vides persistées, aucun appel hors
//!   noyau tenté vers ce membre, la facade n'annonce aucune extension pour lui ;
//! - la facade `getOpenSubsonicExtensions` agrège l'union des extensions des
//!   membres **sains** uniquement ;
//! - `ping` KO → profil dégradé persisté, mis à jour au refresh suivant ;
//! - un membre retiré du registre voit son profil supprimé (pas d'orphelin).

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};

use subnet::app::AppState;
use subnet::client::auth::md5_hex;
use subnet::config::{Config, UserConfig};
use subnet::domain::MemberId;
use subnet::registry::manifest::{CredentialRef, ManifestBody, ManifestMember, SignedManifest};
use subnet::registry::member::Transport;
use subnet::registry::status::MemberStatus;
use subnet::subsonic_stub;

const STUB_PASSWORD: &str = "stub-password";
const AUTH_SALT: &str = "abc123";
const ALICE_PASS: &str = "alice-pass";

const MANIFEST_SECRET_HEX: &str =
    "1111111111111111111111111111111111111111111111111111111111111111";
const ENV_OPEN_API_KEY: &str = "SUBNET_B2_TEST_OPEN_API_KEY";
const ENV_PUR_PASSWORD: &str = "SUBNET_B2_TEST_PUR_PASSWORD";

/// Query d'auth facade pour un utilisateur au mot de passe (token legacy).
fn auth_q(user: &str, pass: &str) -> String {
    format!(
        "u={user}&s={AUTH_SALT}&t={}",
        md5_hex(format!("{pass}{AUTH_SALT}"))
    )
}

fn temp_db_url(tag: &str) -> String {
    static N: AtomicUsize = AtomicUsize::new(0);
    let mut p = std::env::temp_dir();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    p.push(format!(
        "subnet-b2-{tag}-{}-{}-{nanos}.db",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    format!("sqlite://{}?mode=rwc", p.display())
}

fn manifest_member(id: &str, url: &str, credential: CredentialRef) -> ManifestMember {
    ManifestMember {
        id: id.to_string(),
        url: url.to_string(),
        transport: Transport::Direct,
        service_user: "subnet".to_string(),
        contact: None,
        credential,
    }
}

/// Écrit un manifeste signé (HMAC) temporaire avec les membres donnés.
fn write_signed_manifest(members: Vec<ManifestMember>) -> String {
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
        "subnet-b2-manifest-{}-{}-{nanos}.json",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, serde_json::to_string_pretty(&signed).unwrap()).unwrap();
    path.display().to_string()
}

fn test_config(manifest_path: String, db_tag: &str) -> Config {
    Config {
        listen_addr: "127.0.0.1:0".to_string(),
        database_url: temp_db_url(db_tag),
        manifest_path,
        manifest_hmac_secret: format!("hex:{MANIFEST_SECRET_HEX}"),
        stream_token_secret: format!("hex:{}", "11".repeat(32)),
        stream_token_ttl_secs: 300,
        scan_interval_secs: 3600,
        health_check_interval_secs: 30,
        member_request_timeout_secs: 5,
        users: vec![UserConfig {
            name: "alice".to_string(),
            password: Some(ALICE_PASS.to_string()),
            api_key: None,
        }],
    }
}

/// Membre OpenSubsonic (stub en mode open_subsonic, auth apiKey) + Hub construit.
async fn hub_with_open_member() -> (std::sync::Arc<subsonic_stub::StubState>, AppState) {
    let (stub_url, stub) =
        subsonic_stub::spawn_with(SocketAddr::from(([127, 0, 0, 1], 0)), STUB_PASSWORD, true).await;
    std::env::set_var(ENV_OPEN_API_KEY, STUB_PASSWORD);
    let manifest = write_signed_manifest(vec![manifest_member(
        "open",
        &stub_url,
        CredentialRef::ApiKey {
            env: ENV_OPEN_API_KEY.to_string(),
        },
    )]);
    let state = AppState::build(test_config(manifest, "open"))
        .await
        .expect("build du Hub");
    state.registry.refresh_health(&state.store).await;
    (stub, state)
}

/// Membre Subsonic pur (stub sans extension, auth token legacy) + Hub construit.
async fn hub_with_pure_member() -> (std::sync::Arc<subsonic_stub::StubState>, AppState) {
    let (stub_url, stub) =
        subsonic_stub::spawn(SocketAddr::from(([127, 0, 0, 1], 0)), STUB_PASSWORD).await;
    std::env::set_var(ENV_PUR_PASSWORD, STUB_PASSWORD);
    let manifest = write_signed_manifest(vec![manifest_member(
        "pur",
        &stub_url,
        CredentialRef::Password {
            env: ENV_PUR_PASSWORD.to_string(),
        },
    )]);
    let state = AppState::build(test_config(manifest, "pur"))
        .await
        .expect("build du Hub");
    state.registry.refresh_health(&state.store).await;
    (stub, state)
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

async fn get_json(http: &reqwest::Client, url: &str) -> Value {
    let resp = http.get(url).send().await.unwrap();
    assert_eq!(resp.status(), 200, "{url}");
    resp.json().await.unwrap()
}

// --- Critère 1 : profil de capacités persisté ---

/// Membre OpenSubsonic : `ping` + `getOpenSubsonicExtensions` → profil persisté
/// avec extensions (lyrics, transcoding, apiKeyAuthentication), version serveur.
#[tokio::test]
async fn profil_opensubsonic_persiste_avec_extensions_annoncees() {
    let (_stub, state) = hub_with_open_member().await;
    let id = MemberId("open".into());

    // En mémoire.
    let m = state.registry.get(&id).await.expect("membre 'open'");
    assert_eq!(m.status, MemberStatus::Up, "ping OK + annonces → up");
    assert!(m.supports("lyrics"));
    assert!(m.supports("transcoding"));
    assert!(m.supports("formPost"), "formPost annoncé par le stub");
    assert_eq!(m.server_version.as_deref(), Some("6.0.2-stub"));

    // Persisté en base (critère « persisté »).
    let p = state
        .store
        .member_profile(&id)
        .await
        .expect("lecture base")
        .expect("profil persisté après découverte");
    assert_eq!(p.status(), MemberStatus::Up, "ping OK + annonces → up");
    assert!(p.announced, "extensions annoncées → announced=true");
    assert_eq!(p.server_version.as_deref(), Some("6.0.2-stub"));
    assert_eq!(p.url, m.url);
    assert!(p.updated_at > 0, "horodatage de découverte renseigné");
    assert!(p.supports("lyrics"));
    assert!(p.supports("transcoding"));
    assert!(p.supports("apiKeyAuthentication"));
    let lyrics = p.capabilities.iter().find(|e| e.name == "lyrics").unwrap();
    assert_eq!(lyrics.versions, vec![1, 2]);

    // Agrégation cluster = union des membres sains.
    let caps = state.registry.capabilities().await;
    assert!(caps
        .iter()
        .any(|c| c.name == "lyrics" && c.versions == vec![1, 2]));
    assert!(caps.iter().any(|c| c.name == "transcoding"));

    // Le profil persisté est celui de tous les membres.
    let all = state.store.member_profiles().await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0], p);
}

/// La facade `getOpenSubsonicExtensions` annonce les capacités du membre
/// OpenSubsonic sain (profil agrégé = source d'affichage côté client).
#[tokio::test]
async fn facade_annonce_les_extensions_du_membre_opensubsonic() {
    let (_stub, state) = hub_with_open_member().await;
    let hub = spawn_hub(state).await;
    let http = reqwest::Client::new();
    let auth = auth_q("alice", ALICE_PASS);
    let body = get_json(
        &http,
        &format!("{hub}/rest/getOpenSubsonicExtensions.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    let exts = &body["subsonic-response"]["openSubsonicExtensions"];
    assert!(exts
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["name"] == "lyrics"));
    assert!(exts
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["name"] == "transcoding"));
}

// --- Critère 2 : comportement défini pour un membre sans annonce (noyau 1.13+) ---

/// Membre Subsonic pur (aucune annonce) : profil persisté `announced=false`,
/// capacités vides, membre sain ; **aucun appel hors noyau** tenté vers lui
/// pendant la découverte, et la facade n'annonce aucune extension.
#[tokio::test]
async fn profil_sans_annonce_noyau_113_persiste_et_aucun_appel_hors_noyau() {
    let (stub, state) = hub_with_pure_member().await;
    let id = MemberId("pur".into());

    // Profil persisté : comportement « sans annonce » explicite.
    let p = state
        .store
        .member_profile(&id)
        .await
        .unwrap()
        .expect("profil persisté");
    assert_eq!(
        p.status(),
        MemberStatus::Degraded,
        "ping OK sans annonce → degraded"
    );
    assert!(
        !p.announced,
        "aucune annonce → announced=false (noyau 1.13+)"
    );
    assert!(p.capabilities.is_empty(), "capacités vides persistées");
    assert_eq!(p.server_version.as_deref(), Some("6.0.2-stub"));

    // Découverte = ping + getOpenSubsonicExtensions uniquement : aucun
    // appel hors noyau vers un membre sans annonce.
    let called = stub.called_endpoints();
    for ep in &called {
        assert!(
            ep == "ping" || ep == "getOpenSubsonicExtensions",
            "appel inattendu pendant la découverte : {ep} (appelés: {called:?})"
        );
    }
    assert!(called.contains(&"ping".to_string()));
    assert!(called.contains(&"getOpenSubsonicExtensions".to_string()));

    // La facade se comporte comme un serveur noyau 1.13+ : liste vide.
    let hub = spawn_hub(state).await;
    let http = reqwest::Client::new();
    let auth = auth_q("alice", ALICE_PASS);
    let body = get_json(
        &http,
        &format!("{hub}/rest/getOpenSubsonicExtensions.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(
        body["subsonic-response"]["openSubsonicExtensions"],
        json!([]),
        "membre sans annonce → facade en mode noyau 1.13+"
    );
}

/// `ping` KO → profil dégradé persisté (healthy=false, announced=false) ;
/// au refresh suivant le profil est mis à jour (upsert, pas de doublon).
#[tokio::test]
async fn ping_ko_persiste_profil_degrade_puis_maj() {
    let (stub, state) = hub_with_pure_member().await;
    let id = MemberId("pur".into());

    stub.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let p = state
        .store
        .member_profile(&id)
        .await
        .unwrap()
        .expect("profil");
    assert_eq!(p.status(), MemberStatus::Down, "ping KO → down, persisté");
    assert!(!p.announced);
    assert!(p.capabilities.is_empty());
    assert!(p.server_version.is_none(), "pas de version si ping KO");

    // Retour à la normale : le profil est mis à jour en place.
    stub.fail_ping.store(false, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let p2 = state
        .store
        .member_profile(&id)
        .await
        .unwrap()
        .expect("profil");
    assert_eq!(p2.status(), MemberStatus::Degraded);
    assert!(!p2.announced, "toujours sans annonce (Subsonic pur)");
    assert!(p2.updated_at >= p.updated_at);
    assert_eq!(
        state.store.member_profiles().await.unwrap().len(),
        1,
        "upsert : pas de doublon de profil"
    );
}

// --- Agrégation cluster et nettoyage des orphelins ---

/// Deux membres (un OpenSubsonic, un pur) : la facade agrège l'union des
/// extensions des membres **sains** ; si le membre OpenSubsonic tombe,
/// seules les extensions restantes (aucune) sont annoncées.
#[tokio::test]
async fn facade_agrege_union_des_membres_sains_uniquement() {
    let (open_url, open_stub) =
        subsonic_stub::spawn_with(SocketAddr::from(([127, 0, 0, 1], 0)), STUB_PASSWORD, true).await;
    let (pur_url, _pur_stub) =
        subsonic_stub::spawn(SocketAddr::from(([127, 0, 0, 1], 0)), STUB_PASSWORD).await;
    std::env::set_var(ENV_OPEN_API_KEY, STUB_PASSWORD);
    std::env::set_var(ENV_PUR_PASSWORD, STUB_PASSWORD);
    let manifest = write_signed_manifest(vec![
        manifest_member(
            "open",
            &open_url,
            CredentialRef::ApiKey {
                env: ENV_OPEN_API_KEY.to_string(),
            },
        ),
        manifest_member(
            "pur",
            &pur_url,
            CredentialRef::Password {
                env: ENV_PUR_PASSWORD.to_string(),
            },
        ),
    ]);
    let state = AppState::build(test_config(manifest, "deux"))
        .await
        .expect("build");
    state.registry.refresh_health(&state.store).await;

    // Deux profils persistés.
    let profiles = state.store.member_profiles().await.unwrap();
    assert_eq!(profiles.len(), 2);
    let open = profiles
        .iter()
        .find(|p| p.member == MemberId("open".into()))
        .unwrap();
    let pur = profiles
        .iter()
        .find(|p| p.member == MemberId("pur".into()))
        .unwrap();
    assert!(open.announced && open.supports("lyrics"));
    assert!(!pur.announced && pur.capabilities.is_empty());

    let hub = spawn_hub(state.clone()).await;
    let http = reqwest::Client::new();
    let auth = auth_q("alice", ALICE_PASS);
    let body = get_json(
        &http,
        &format!("{hub}/rest/getOpenSubsonicExtensions.view?v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    let exts = body["subsonic-response"]["openSubsonicExtensions"]
        .as_array()
        .unwrap();
    assert!(
        exts.iter().any(|e| e["name"] == "lyrics"),
        "union: {exts:?}"
    );

    // Le membre OpenSubsonic tombe : il n'est plus sain → ses extensions
    // disparaissent de l'agrégation (le membre pur n'en annonce aucune).
    open_stub.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let caps = state.registry.capabilities().await;
    assert!(
        caps.is_empty(),
        "membre dégradé exclu de l'agrégation: {caps:?}"
    );
    let p = state
        .store
        .member_profile(&MemberId("open".into()))
        .await
        .unwrap()
        .expect("profil open");
    assert_eq!(
        p.status(),
        MemberStatus::Down,
        "profil down persisté après ping KO"
    );
}

/// Un membre retiré du manifeste voit son profil orphelin supprimé au
/// prochain refresh (pas de profil persistant sans membre).
#[tokio::test]
async fn profil_orphelin_supprime_quand_membre_retire_du_manifeste() {
    let (open_url, _s1) =
        subsonic_stub::spawn_with(SocketAddr::from(([127, 0, 0, 1], 0)), STUB_PASSWORD, true).await;
    let (pur_url, _s2) =
        subsonic_stub::spawn(SocketAddr::from(([127, 0, 0, 1], 0)), STUB_PASSWORD).await;
    std::env::set_var(ENV_OPEN_API_KEY, STUB_PASSWORD);
    std::env::set_var(ENV_PUR_PASSWORD, STUB_PASSWORD);
    let manifest2 = write_signed_manifest(vec![
        manifest_member(
            "open",
            &open_url,
            CredentialRef::ApiKey {
                env: ENV_OPEN_API_KEY.to_string(),
            },
        ),
        manifest_member(
            "pur",
            &pur_url,
            CredentialRef::Password {
                env: ENV_PUR_PASSWORD.to_string(),
            },
        ),
    ]);
    // Même base pour les deux builds : on réutilise l'URL de la première config.
    let cfg = test_config(manifest2, "orphelin");
    let db_url = cfg.database_url.clone();
    let state = AppState::build(cfg).await.expect("build 2 membres");
    state.registry.refresh_health(&state.store).await;
    assert_eq!(state.store.member_profiles().await.unwrap().len(), 2);

    // Nouveau manifeste : seul 'open' reste. Même base de données.
    let manifest1 = write_signed_manifest(vec![manifest_member(
        "open",
        &open_url,
        CredentialRef::ApiKey {
            env: ENV_OPEN_API_KEY.to_string(),
        },
    )]);
    let mut cfg2 = test_config(manifest1, "orphelin");
    cfg2.database_url = db_url;
    let state2 = AppState::build(cfg2).await.expect("build 1 membre");
    state2.registry.refresh_health(&state2.store).await;
    let profiles = state2.store.member_profiles().await.unwrap();
    assert_eq!(
        profiles.len(),
        1,
        "profil orphelin 'pur' supprimé: {profiles:?}"
    );
    assert_eq!(profiles[0].member, MemberId("open".into()));
}
