//! Tests dédiés de l'issue #7 (B3) — Santé continue des membres.
//!
//! Couvre les critères d'acceptation :
//! - **statut par membre (up/down/degraded) consultable** : en mémoire
//!   (`Registry::members()`) et persisté en base (`member_profiles`, statut
//!   déduit), affichable via `subnet members` (`format_member_profiles`) ;
//! - **ping périodique** : boucle de sondage dédiée (`spawn_health_checks`,
//!   `health_check_interval_secs`) qui bascule le statut sans intervention ;
//! - **bascule immédiate sans erreur côté client** : dès le `ping` KO d'un
//!   membre, les requêtes suivantes l'esquivent (les autres membres répondent,
//!   aucun appel ne lui est adressé) ; si tous les membres sont `down`,
//!   réponse 503 propre.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};

use subnet::app::AppState;
use subnet::client::auth::md5_hex;
use subnet::config::{Config, UserConfig};
use subnet::domain::MemberId;
use subnet::registry::manifest::{CredentialRef, ManifestBody, ManifestMember, SignedManifest};
use subnet::registry::member::Transport;
use subnet::registry::profile::format_member_profiles;
use subnet::registry::status::MemberStatus;
use subnet::subsonic_stub;

const STUB_PASSWORD: &str = "stub-password";
const AUTH_SALT: &str = "abc123";
const ALICE_PASS: &str = "alice-pass";

const MANIFEST_SECRET_HEX: &str =
    "1111111111111111111111111111111111111111111111111111111111111111";
const ENV_OPEN_API_KEY: &str = "SUBNET_B3_TEST_OPEN_API_KEY";
const ENV_PUR_PASSWORD: &str = "SUBNET_B3_TEST_PUR_PASSWORD";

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
        "subnet-b3-{tag}-{}-{}-{nanos}.db",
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

fn open_credential() -> CredentialRef {
    std::env::set_var(ENV_OPEN_API_KEY, STUB_PASSWORD);
    CredentialRef::ApiKey {
        env: ENV_OPEN_API_KEY.to_string(),
    }
}

fn pure_credential() -> CredentialRef {
    std::env::set_var(ENV_PUR_PASSWORD, STUB_PASSWORD);
    CredentialRef::Password {
        env: ENV_PUR_PASSWORD.to_string(),
    }
}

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
        "subnet-b3-manifest-{}-{}-{nanos}.json",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, serde_json::to_string_pretty(&signed).unwrap()).unwrap();
    path.display().to_string()
}

fn test_config(manifest_path: String, db_tag: &str, health_interval_secs: u64) -> Config {
    Config {
        listen_addr: "127.0.0.1:0".to_string(),
        database_url: temp_db_url(db_tag),
        manifest_path,
        manifest_hmac_secret: format!("hex:{MANIFEST_SECRET_HEX}"),
        stream_token_secret: format!("hex:{}", "11".repeat(32)),
        stream_token_ttl_secs: 300,
        scan_interval_secs: 3600,
        health_check_interval_secs: health_interval_secs,
        member_request_timeout_secs: 5,
        users: vec![UserConfig {
            name: "alice".to_string(),
            password: Some(ALICE_PASS.to_string()),
            api_key: None,
        }],
    }
}

async fn spawn_stub(open_subsonic: bool) -> (String, std::sync::Arc<subsonic_stub::StubState>) {
    subsonic_stub::spawn_with(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        STUB_PASSWORD,
        open_subsonic,
    )
    .await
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

async fn get_json(http: &reqwest::Client, url: &str) -> (u16, Value) {
    let resp = http.get(url).send().await.unwrap();
    let status = resp.status().as_u16();
    let body = resp.json().await.unwrap();
    (status, body)
}

// --- Critère 1 : statut up/down/degraded consultable ---

/// Trois membres : OpenSubsonic (up), Subsonic pur (degraded), ping KO (down).
/// Statut consultable en mémoire et persisté en base.
#[tokio::test]
async fn statuts_trois_etats_consultables_en_memoire_et_en_base() {
    let (open_url, _s1) = spawn_stub(true).await;
    let (pur_url, _s2) = spawn_stub(false).await;
    let (down_url, down_stub) = spawn_stub(true).await;
    down_stub.fail_ping.store(true, Ordering::SeqCst);

    let manifest = write_signed_manifest(vec![
        manifest_member("open", &open_url, open_credential()),
        manifest_member("pur", &pur_url, pure_credential()),
        manifest_member("down", &down_url, open_credential()),
    ]);
    let state = AppState::build(test_config(manifest, "statuts", 30))
        .await
        .expect("build");
    state.registry.refresh_health(&state.store).await;

    // En mémoire : les 3 états.
    let members = state.registry.members().await;
    let status_of = |id: &str| {
        members
            .iter()
            .find(|m| m.id == MemberId(id.into()))
            .unwrap()
            .status
    };
    assert_eq!(
        status_of("open"),
        MemberStatus::Up,
        "ping OK + annonces → up"
    );
    assert_eq!(
        status_of("pur"),
        MemberStatus::Degraded,
        "ping OK sans annonce → degraded"
    );
    assert_eq!(status_of("down"), MemberStatus::Down, "ping KO → down");
    // Disponibilité : up + degraded disponibles, down esquivé.
    let avail = state.registry.available_members().await;
    assert_eq!(avail.len(), 2);
    assert!(avail.iter().all(|m| m.id != MemberId("down".into())));

    // Persisté en base : profil consultable, statut déduit (up/down/degraded).
    for (id, expected) in [
        ("open", MemberStatus::Up),
        ("pur", MemberStatus::Degraded),
        ("down", MemberStatus::Down),
    ] {
        let p = state
            .store
            .member_profile(&MemberId(id.into()))
            .await
            .unwrap()
            .expect("profil persisté");
        assert_eq!(p.status(), expected, "profil {id}");
    }

    // Affichable (`subnet members` → format_member_profiles).
    let profiles = state.store.member_profiles().await.unwrap();
    let txt = format_member_profiles(&profiles);
    assert!(txt.contains("statut: up"), "{txt}");
    assert!(txt.contains("statut: degraded"), "{txt}");
    assert!(txt.contains("statut: down"), "{txt}");
}

// --- Critère 2 : bascule immédiate sans erreur côté client ---

/// Un membre tombe (`ping` KO) : dès le refresh suivant, les requêtes de la
/// facade l'esquivent — aucun appel ne lui est adressé, l'autre membre
/// répond 200 sans erreur côté client ; une requête ciblée sur le membre down
/// reçoit un 503 propre. Tous down → 503 propre.
#[tokio::test]
async fn bascule_down_immediate_et_requetes_esquivent_sans_erreur() {
    let (open_url, open_stub) = spawn_stub(true).await;
    let (pur_url, pur_stub) = spawn_stub(false).await;

    let manifest = write_signed_manifest(vec![
        manifest_member("open", &open_url, open_credential()),
        manifest_member("pur", &pur_url, pure_credential()),
    ]);
    let state = AppState::build(test_config(manifest, "bascule", 30))
        .await
        .expect("build");
    state.registry.refresh_health(&state.store).await;
    let hub = spawn_hub(state.clone()).await;
    let http = reqwest::Client::new();
    let auth = auth_q("alice", ALICE_PASS);

    // Avant la panne : les deux membres répondent à search3.
    let (status, body) = get_json(
        &http,
        &format!("{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["subsonic-response"]["status"], "ok");

    // Panne du membre 'open' + sonde : bascule immédiate.
    open_stub.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    assert_eq!(
        state
            .registry
            .get(&MemberId("open".into()))
            .await
            .unwrap()
            .status,
        MemberStatus::Down
    );

    // Requête suivante : 200, servie par 'pur' — aucune erreur côté client.
    let before_down_calls = open_stub.called_endpoints().len();
    let (status, body) = get_json(
        &http,
        &format!("{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(status, 200, "bascule immédiate : l'autre membre répond");
    assert_eq!(body["subsonic-response"]["status"], "ok");
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap();
    assert!(
        songs
            .iter()
            .all(|s| s["id"].as_str().unwrap().starts_with("pur.")),
        "seul le membre disponible a répondu: {songs:?}"
    );
    // Aucun appel adressé au membre down par la requête.
    assert_eq!(
        open_stub.called_endpoints().len(),
        before_down_calls,
        "membre down esquivé : aucun appel ne lui est adressé"
    );

    // Requête ciblée sur le membre down (id composé) → 503 propre.
    let (status, body) = get_json(
        &http,
        &format!("{hub}/rest/getAlbum.view?id=open.al-1&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(
        status, 503,
        "membre down → 503 propre, pas d'erreur interne"
    );
    assert_eq!(body["subsonic-response"]["status"], "failed");

    // Tous les membres down → 503 propre « aucun membre disponible ».
    pur_stub.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let (status, body) = get_json(
        &http,
        &format!("{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(status, 503);
    assert_eq!(body["subsonic-response"]["status"], "failed");

    // Retour à la normale : 'open' redevient up, les requêtes repartent.
    open_stub.fail_ping.store(false, Ordering::SeqCst);
    pur_stub.fail_ping.store(false, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    assert_eq!(
        state
            .registry
            .get(&MemberId("open".into()))
            .await
            .unwrap()
            .status,
        MemberStatus::Up
    );
    let (status, _) = get_json(
        &http,
        &format!("{hub}/rest/search3.view?query=love&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(status, 200);
}

/// **Ping périodique** : la boucle de sondage (`spawn_health_checks`,
/// intervalle 1 s en test) bascule le membre en `down` toute seule après la
/// panne, sans appel manuel de refresh — et le profil persisté suit.
#[tokio::test]
async fn health_check_periodique_bascule_sans_intervention() {
    let (open_url, open_stub) = spawn_stub(true).await;
    let manifest =
        write_signed_manifest(vec![manifest_member("open", &open_url, open_credential())]);
    // Intervalle de sonde court (1 s) pour le test.
    let state = AppState::build(test_config(manifest, "periodique", 1))
        .await
        .expect("build");
    state.registry.refresh_health(&state.store).await;
    assert_eq!(
        state
            .registry
            .get(&MemberId("open".into()))
            .await
            .unwrap()
            .status,
        MemberStatus::Up
    );

    // Démarre la boucle de santé continue, puis panne du membre.
    state.spawn_health_checks();
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    open_stub.fail_ping.store(true, Ordering::SeqCst);

    // Sans aucun refresh manuel : la sonde périodique bascule le membre.
    tokio::time::sleep(std::time::Duration::from_millis(2500)).await;
    let m = state
        .registry
        .get(&MemberId("open".into()))
        .await
        .unwrap()
        .clone();
    assert_eq!(m.status, MemberStatus::Down, "sonde périodique → down auto");
    // Le profil persisté suit la bascule.
    let p = state
        .store
        .member_profile(&MemberId("open".into()))
        .await
        .unwrap()
        .expect("profil");
    assert_eq!(p.status(), MemberStatus::Down);
    assert!(p.updated_at > 0);

    // Le membre n'est plus destinataire des requêtes.
    assert!(state.registry.available_members().await.is_empty());
    let _ = json!(null); // json importé pour les tests de facade (évite warning)
}
