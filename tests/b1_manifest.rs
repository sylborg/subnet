//! Tests dédiés de l'issue #5 (B1) — Manifeste de cluster v1.
//!
//! Couvre les critères d'acceptation :
//! - schéma versionné, validation stricte (champs inconnus, version, règles de domaine) ;
//! - signature HMAC vérifiée au chargement, refus intégral si invalide ;
//! - aucun credential en clair dans le dépôt (références `env:` uniquement,
//!   résolues au chargement depuis l'environnement).

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{json, Value};

use subnet::registry::manifest::{
    CredentialRef, ManifestBody, ManifestMember, NotifyRef, SignedManifest, MANIFEST_VERSION,
};
use subnet::registry::member::Transport;
use subnet::registry::Registry;

/// Secret HMAC de test (32 octets).
const SECRET: &[u8] = &[0x42u8; 32];

fn member(id: &str, url: &str, transport: Transport, credential: CredentialRef) -> ManifestMember {
    ManifestMember {
        id: id.to_string(),
        url: url.to_string(),
        transport,
        service_user: "subnet".to_string(),
        contact: Some("ops@example.tld".to_string()),
        credential,
        notify: None,
    }
}

fn sample_body() -> ManifestBody {
    ManifestBody {
        version: MANIFEST_VERSION,
        cluster: "famille".to_string(),
        allow_nested: false,
        members: vec![member(
            "nas",
            "https://nd.example.tld",
            Transport::Relay,
            CredentialRef::ApiKey {
                env: "SUBNET_B1_TEST_NAS_API_KEY".to_string(),
            },
        )],
    }
}

fn write_temp(name: &str, content: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "subnet-b1-{name}-{}-{}-{nanos}.json",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::write(&path, content).unwrap();
    path
}

/// Écrit un manifeste signé sur disque, retourne son chemin.
fn write_signed(name: &str, body: &ManifestBody) -> PathBuf {
    let signed = SignedManifest::sign(body, SECRET).expect("sign");
    write_temp(name, &serde_json::to_string_pretty(&signed).unwrap())
}

// --- Critère 1 : schéma versionné, validation stricte ---

#[test]
fn schema_versionne_rejette_les_versions_inconnues() {
    // version absente → champ requis, rejet au parsing.
    let mut v = json!({
        "manifest": { "cluster": "c", "allow_nested": false, "members": [] },
        "signature": "hex:00"
    });
    let raw = serde_json::to_string(&v).unwrap();
    let err = serde_json::from_str::<SignedManifest>(&raw).expect_err("version requise");
    assert!(err.to_string().contains("version"), "{err}");

    // version 2 signée correctement → signature OK mais schéma rejeté.
    let mut body = sample_body();
    body.version = 2;
    let path = write_signed("version2", &body);
    let err = SignedManifest::load(&path, SECRET).expect_err("version 2 non supportée");
    assert!(err.to_string().contains("non supportée"), "{err}");
    std::fs::remove_file(&path).ok();

    // v1 acceptée.
    let path = write_signed("version1", &sample_body());
    let signed = SignedManifest::load(&path, SECRET).expect("v1 acceptée");
    assert_eq!(signed.manifest.version, MANIFEST_VERSION);
    std::fs::remove_file(&path).ok();
    v.as_object_mut().unwrap().clear();
}

#[test]
fn validation_stricte_rejette_champs_inconnus_et_regles_de_domaine() {
    let cases: Vec<(&str, Value)> = vec![
        (
            "champ inconnu au niveau racine",
            json!({"version": 1, "cluster": "c", "allow_nested": false, "members": [], "foo": 1}),
        ),
        (
            "champ inconnu dans un membre",
            json!({"version": 1, "cluster": "c", "members": [{"id": "a", "url": "https://a.example.tld", "transport": "direct", "service_user": "s", "credential": {"type": "api_key", "env": "E"}, "foo": 1}]}),
        ),
        (
            "credential en clair (champ 'value') interdit par le schéma",
            json!({"version": 1, "cluster": "c", "members": [{"id": "a", "url": "https://a.example.tld", "transport": "direct", "service_user": "s", "credential": {"type": "api_key", "value": "SECRET-EN-CLAIR"}}]}),
        ),
        (
            "type de credential inconnu",
            json!({"version": 1, "cluster": "c", "members": [{"id": "a", "url": "https://a.example.tld", "transport": "direct", "service_user": "s", "credential": {"type": "kerberos", "env": "E"}}]}),
        ),
        (
            "transport inconnu",
            json!({"version": 1, "cluster": "c", "members": [{"id": "a", "url": "https://a.example.tld", "transport": "pigeon", "service_user": "s", "credential": {"type": "api_key", "env": "E"}}]}),
        ),
        (
            "champ credential requis",
            json!({"version": 1, "cluster": "c", "members": [{"id": "a", "url": "https://a.example.tld", "transport": "direct", "service_user": "s"}]}),
        ),
    ];
    for (label, body_json) in cases {
        let raw = json!({"manifest": body_json, "signature": "hex:00"}).to_string();
        let err = serde_json::from_str::<SignedManifest>(&raw)
            .expect_err(&format!("{label} doit être rejeté au parsing strict"));
        assert!(
            !err.to_string().is_empty(),
            "{label}: parsing strict attendu, got {err}"
        );
    }

    // Règles de domaine (body signé valide, puis validate).
    let mut body = sample_body();
    let mut check = |label: &str, mutate: &dyn Fn(&mut ManifestBody)| {
        let mut b = sample_body();
        mutate(&mut b);
        let err = b.validate().expect_err(label);
        assert!(!err.to_string().is_empty(), "{label}: {err}");
        let _ = &mut body;
    };
    check("members vide", &|b| b.members.clear());
    check("cluster vide", &|b| b.cluster = "  ".into());
    check("allow_nested=true interdit en v1", &|b| {
        b.allow_nested = true
    });
    check("id avec '.' invalide", &|b| b.members[0].id = "a.b".into());
    check("id vide", &|b| b.members[0].id = String::new());
    check("id en double", &|b| {
        b.members.push(b.members[0].clone());
    });
    check("url vide", &|b| b.members[0].url = " ".into());
    check("service_user vide", &|b| {
        b.members[0].service_user = "".into()
    });
    check("contact vide", &|b| b.members[0].contact = Some("".into()));
    check("nom de var d'env invalide", &|b| {
        b.members[0].credential = CredentialRef::Password { env: "A B".into() };
    });
    // Corps sain accepté.
    sample_body().validate().expect("body sain valide");
}

/// Validation anti-SSRF des URL de membres, déplacée du chargement de la
/// config vers le chargement du manifeste (issue #37 + #5).
#[test]
fn url_membre_validee_contre_ssrf_au_chargement() {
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
        let mut body = sample_body();
        body.members[0].url = url.to_string();
        let path = write_signed(&format!("ssrf-ref-{i}"), &body);
        let err =
            SignedManifest::load(&path, SECRET).expect_err(&format!("{url} doit être refusée"));
        assert!(err.to_string().contains("membre 'nas'"), "{url}: {err}");
        std::fs::remove_file(&path).ok();
    }
    let accepted = [
        "https://nd.example.tld",
        "http://127.0.0.1:4599",    // loopback (tests / stub local)
        "http://192.168.1.10:4040", // RFC1918 (NAS en LAN)
        "http://nas.local:4040",    // mDNS
    ];
    for (i, url) in accepted.iter().enumerate() {
        let mut body = sample_body();
        body.members[0].url = url.to_string();
        let path = write_signed(&format!("ssrf-ok-{i}"), &body);
        SignedManifest::load(&path, SECRET)
            .unwrap_or_else(|e| panic!("{url} doit être acceptée: {e}"));
        std::fs::remove_file(&path).ok();
    }
}

// --- Critère 2 : signature vérifiée au chargement, refus si invalide ---

#[test]
fn round_trip_sign_load_verify() {
    let path = write_signed("roundtrip", &sample_body());
    let signed = SignedManifest::load(&path, SECRET).expect("load OK");
    signed.verify(SECRET).expect("verify OK");
    assert_eq!(signed.manifest.cluster, "famille");
    assert_eq!(signed.manifest.members.len(), 1);
    assert_eq!(signed.manifest.members[0].id, "nas");
    assert_eq!(signed.manifest.members[0].transport, Transport::Relay);
    assert_eq!(
        signed.manifest.members[0].contact.as_deref(),
        Some("ops@example.tld")
    );
    std::fs::remove_file(&path).ok();
}

#[test]
fn signature_invalide_ou_altere_rejet_integral() {
    // 1. Manifeste signé puis modifié (cluster renommé) : signature ne colle plus.
    let path = write_signed("tampered", &sample_body());
    let raw = std::fs::read_to_string(&path).unwrap();
    let mut v: Value = serde_json::from_str(&raw).unwrap();
    v["manifest"]["cluster"] = json!("pirate");
    let tampered = write_temp("tampered2", &serde_json::to_string(&v).unwrap());
    let err = SignedManifest::load(&tampered, SECRET).expect_err("manifeste altéré → refus");
    assert!(err.to_string().contains("signature"), "{err}");

    // 2. Mauvais secret → refus.
    let err = SignedManifest::load(&path, &[0x00u8; 32]).expect_err("mauvais secret → refus");
    assert!(err.to_string().contains("signature"), "{err}");

    // 3. Signature absente → champ requis, rejet au parsing.
    let raw =
        serde_json::to_string(&json!({"manifest": serde_json::to_value(sample_body()).unwrap()}))
            .unwrap();
    let err = serde_json::from_str::<SignedManifest>(&raw).expect_err("signature requise");
    assert!(err.to_string().contains("signature"), "{err}");

    // 4. Signature mal préfixée / non hex → refus propre.
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    v["signature"] = json!("abcd1234"); // sans 'hex:'
    let p = write_temp("noprefix", &v.to_string());
    let err = SignedManifest::load(&p, SECRET).expect_err("préfixe hex: requis");
    assert!(err.to_string().contains("hex:"), "{err}");
    v["signature"] = json!("hex:zz");
    let p = write_temp("badhex", &v.to_string());
    assert!(SignedManifest::load(&p, SECRET).is_err());

    // 5. Refus intégral au niveau registre : aucun membre n'est chargé.
    let registry = Registry::load(&tampered, SECRET, std::time::Duration::from_secs(1));
    assert!(registry.is_err(), "registre : refus intégral attendu");

    std::fs::remove_file(&path).ok();
    std::fs::remove_file(&tampered).ok();
    std::fs::remove_file(&p).ok();
}

#[test]
fn secret_hmac_trop_court_rejete() {
    assert!(SignedManifest::sign(&sample_body(), &[0x01u8; 8]).is_err());
    assert!(SignedManifest::load(&write_signed("short", &sample_body()), &[0x01u8; 8]).is_err());
}

/// Issue #58 (SEC-N5) : `transport = "direct"` est **refusé au chargement**
/// du manifeste — tant qu'aucun membre ne vérifie le jeton HMAC signé côté
/// membre, une 302 exposerait le credential du compte de service dans l'URL
/// remise au client (jeton perpétuel, invariants §2/§3).
#[test]
fn transport_direct_refuse_au_chargement() {
    let mut body = sample_body();
    body.members[0].transport = Transport::Direct;
    let err = body.validate().expect_err("direct refusé à la validation");
    let msg = err.to_string();
    assert!(msg.contains("direct") && msg.contains("#58"), "{msg}");
    // Le refus vaut aussi au chargement signé complet (load → validate).
    let path = write_signed("direct-refuse", &body);
    let err = SignedManifest::load(&path, SECRET).expect_err("load refuse direct");
    assert!(err.to_string().contains("#58"), "{err}");
    std::fs::remove_file(&path).ok();
}

// --- Critère 3 : aucun credential en clair dans le dépôt ---

#[test]
fn credentials_resolus_depuis_env_et_jamais_loggues() {
    let body = sample_body();
    let cred_ref = body.members[0].credential.clone();
    let var = cred_ref.env_var().to_string();

    // Variable absente → erreur de config explicite (sans la valeur).
    std::env::remove_var(&var);
    let err = cred_ref.resolve("nas").expect_err("env absente → rejet");
    assert!(err.to_string().contains(&var), "{err}");

    // Variable vide → rejet.
    std::env::set_var(&var, "");
    assert!(cred_ref.resolve("nas").is_err());

    // Variable fournie → credential résolu, Debug masqué (invariant §3).
    std::env::set_var(&var, "SUPER-SECRET-KEY");
    let cred = cred_ref.resolve("nas").expect("résolu depuis env");
    let debug = format!("{cred:?}");
    assert!(
        !debug.contains("SUPER-SECRET-KEY"),
        "secret fuité dans Debug: {debug}"
    );
    match cred {
        subnet::registry::manifest::Credential::ApiKey(k) => assert_eq!(k, "SUPER-SECRET-KEY"),
        _ => panic!("api_key attendu"),
    }
    std::env::remove_var(&var);

    // Le registre complet exige que chaque var d'env existe.
    let path = write_signed("resolve", &body);
    assert!(SignedManifest::load(&path, SECRET)
        .expect("load OK")
        .resolve_members()
        .is_err());
    std::env::set_var(&var, "SUPER-SECRET-KEY");
    let resolved = SignedManifest::load(&path, SECRET)
        .expect("load OK")
        .resolve_members()
        .expect("tous les credentials résolus");
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].def.id, "nas");
    std::env::remove_var(&var);
    std::fs::remove_file(&path).ok();
}

/// Chargement d'un manifeste depuis un chemin inexistant → erreur de lecture
/// explicite (pas de panic).
#[test]
fn load_fichier_absent_erreur_propre() {
    let path = PathBuf::from("/nonexistent/manifest.json");
    let err = SignedManifest::load(&path, SECRET).expect_err("fichier absent → erreur");
    assert!(err.to_string().contains("lecture"), "{err}");
}

// --- Config TOML associée au manifeste (issue #5) ---

fn write_toml(name: &str, content: &str) -> PathBuf {
    let path = write_temp(name, content);
    // write_temp ajoute .json : renommer en .toml pour la extension.
    let toml = path.with_extension("toml");
    std::fs::rename(&path, &toml).unwrap();
    toml
}

const TOML_BASE: &str = r#"
listen_addr = "127.0.0.1:0"
database_url = "sqlite://test.db?mode=rwc"
manifest_hmac_secret = "hex:4242424242424242424242424242424242424242424242424242424242424242"
stream_token_secret = "hex:4242424242424242424242424242424242424242424242424242424242424242"
stream_token_ttl_secs = 300
scan_interval_secs = 3600

[[users]]
name = "alice"
password = "x"
"#;

#[test]
fn config_valide_manifest_path_par_defaut_et_secrets() {
    let path = write_toml("cfg-ok", TOML_BASE);
    let cfg = subnet::config::Config::load(&path).expect("config valide");
    assert_eq!(cfg.manifest_path, "manifest.json", "défaut");
    assert_eq!(cfg.manifest_secret_bytes().unwrap(), vec![0x42u8; 32]);
    assert_eq!(cfg.stream_secret_bytes().unwrap(), vec![0x42u8; 32]);
    std::fs::remove_file(&path).ok();
}

#[test]
fn config_rejette_les_champs_invalides_au_load() {
    let cases: Vec<(&str, String)> = vec![
        ("listen_addr vide", TOML_BASE.replace("127.0.0.1:0", "")),
        (
            "manifest_path vide",
            TOML_BASE.replace("[[users]]", "manifest_path = \"\"\n\n[[users]]"),
        ),
    ];
    for (i, (label, content)) in cases.iter().enumerate() {
        let path = write_toml(&format!("cfg-bad-{i}"), content);
        let err = subnet::config::Config::load(&path).expect_err(label);
        assert!(!err.to_string().is_empty(), "{label}: {err}");
        std::fs::remove_file(&path).ok();
    }
}

#[test]
fn config_rejette_les_secrets_invalides() {
    // La validation des secrets a lieu dans manifest_secret_bytes() /
    // stream_secret_bytes() (appelées au build, pas au parse TOML).
    let secret_ok = "hex:4242424242424242424242424242424242424242424242424242424242424242";
    let cases: Vec<(&str, &str, &str)> = vec![
        ("manifest_hmac_secret sans préfixe hex:", "4242", secret_ok),
        ("manifest_hmac_secret hex invalide", "hex:zz", secret_ok),
        (
            "manifest_hmac_secret trop court (<16 octets)",
            "hex:4242",
            secret_ok,
        ),
        ("stream_token_secret sans préfixe hex:", secret_ok, "4242"),
    ];
    for (i, (label, manifest_secret, stream_secret)) in cases.iter().enumerate() {
        let content = format!(
            r#"
listen_addr = "127.0.0.1:0"
database_url = "sqlite://test.db?mode=rwc"
manifest_hmac_secret = "{manifest_secret}"
stream_token_secret = "{stream_secret}"
stream_token_ttl_secs = 300
scan_interval_secs = 3600

[[users]]
name = "alice"
password = "x"
"#
        );
        let path = write_toml(&format!("cfg-secret-{i}"), &content);
        let cfg = subnet::config::Config::load(&path).expect("parse OK");
        let err = cfg
            .manifest_secret_bytes()
            .err()
            .or_else(|| cfg.stream_secret_bytes().err())
            .expect(label);
        assert!(!err.to_string().is_empty(), "{label}: {err}");
        std::fs::remove_file(&path).ok();
    }
}

/// Régression « aucun credential en clair dans le dépôt » : le manifeste
/// d'exemple commité (`manifest.example.json`) ne contient que des références
/// `env:` — jamais de valeur de secret.
#[test]
fn exemple_du_depot_ne_contient_aucun_secret_en_clair() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("manifest.example.json");
    let raw = std::fs::read_to_string(&path).expect("manifest.example.json présent");
    let v: Value = serde_json::from_str(&raw).expect("exemple = corps de manifeste JSON valide");
    let members = v["members"].as_array().expect("members présents");
    assert!(!members.is_empty());
    for m in members {
        let cred = &m["credential"];
        let obj = cred.as_object().expect("credential = objet");
        // Exactement {"type", "env"} : aucune valeur en clair possible.
        let mut keys: Vec<&String> = obj.keys().collect();
        keys.sort();
        assert_eq!(
            keys,
            vec![&"env".to_string(), &"type".to_string()],
            "credential doit être une référence env uniquement : {cred}"
        );
        assert!(obj["env"].as_str().unwrap().starts_with("SUBNET_"));
        assert_ne!(obj["type"].as_str().unwrap(), "");
    }
}

/// Issue #8 (B4) : le token `notify` du manifeste est une référence `env`
/// résolue au chargement (jamais en clair), comme les credentials ; un nom
/// de variable invalide est rejeté à la validation.
///
/// Utilise ses propres variables d'env (les tests tournent en parallèle
/// dans le même process : jamais de var partagée avec un autre test).
#[test]
fn notify_token_resolu_depuis_env_et_valide() {
    let cred_var = "SUBNET_B1_TEST_NOTIFY_CRED";
    let var = "SUBNET_B1_TEST_NOTIFY_TOKEN";
    let mut body = sample_body();
    body.members[0].credential = CredentialRef::ApiKey {
        env: cred_var.to_string(),
    };
    body.members[0].notify = Some(NotifyRef {
        env: var.to_string(),
    });
    std::env::set_var(cred_var, "k"); // credential posé

    // env notify absente → resolve_members échoue (pas de notify ouvert).
    std::env::remove_var(var);
    let signed = SignedManifest::sign(&body, SECRET).expect("sign");
    assert!(signed.resolve_members().is_err());

    // env fournie → token résolu.
    std::env::set_var(var, "tok-123");
    let resolved = signed.resolve_members().expect("résolu");
    assert_eq!(resolved[0].notify_token.as_deref(), Some("tok-123"));

    // Sans notify déclaré → None, resolve_members fonctionne sans l'env notify.
    let mut body2 = sample_body();
    body2.members[0].credential = CredentialRef::ApiKey {
        env: cred_var.to_string(),
    };
    let signed = SignedManifest::sign(&body2, SECRET).expect("sign");
    let resolved = signed.resolve_members().unwrap();
    assert_eq!(resolved[0].notify_token, None);

    // Nom de variable invalide → rejet à la validation.
    let mut bad = sample_body();
    bad.members[0].notify = Some(NotifyRef { env: "A B".into() });
    assert!(bad.validate().is_err());

    std::env::remove_var(var);
    std::env::remove_var(cred_var);
}
