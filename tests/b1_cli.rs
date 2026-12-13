//! Tests CLI de l'issue #5 (B1) : `subnet manifest sign|verify`.
//!
//! Le binaire est invoqué via `CARGO_BIN_EXE_subnet` (aucun membre réel
//! contacté : sign/verify ne démarrent pas le serveur).

use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use subnet::registry::manifest::{ManifestBody, SignedManifest};

/// Secret HMAC de test (32 octets = "42" x 32 en hex).
const SECRET_HEX: &str = "4242424242424242424242424242424242424242424242424242424242424242";

fn temp_path(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "subnet-b1cli-{name}-{}-{}-{nanos}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ))
}

/// Écrit une config TOML valide minimale (un user, secrets de test).
fn write_config() -> PathBuf {
    let path = temp_path("config.toml");
    std::fs::write(
        &path,
        format!(
            r#"
listen_addr = "127.0.0.1:0"
database_url = "sqlite://test.db?mode=rwc"
manifest_hmac_secret = "hex:{SECRET_HEX}"
stream_token_secret = "hex:{SECRET_HEX}"
stream_token_ttl_secs = 300
scan_interval_secs = 3600

[[users]]
name = "alice"
password = "x"
"#
        ),
    )
    .unwrap();
    path
}

fn body_json() -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "version": 1,
        "cluster": "famille",
        "allow_nested": false,
        "members": [
            {
                "id": "nas",
                "url": "https://nd.example.tld",
                "transport": "direct",
                "service_user": "subnet",
                "contact": "ops@example.tld",
                "credential": { "type": "api_key", "env": "SUBNET_CLI_TEST_NAS_API_KEY" }
            }
        ]
    }))
    .unwrap()
}

/// Lance `subnet --config <cfg> <args...>` et retourne (code, stdout, stderr).
fn run_cli(config: &PathBuf, args: &[&str]) -> (Option<i32>, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_subnet"))
        .arg("--config")
        .arg(config)
        .args(args)
        .output()
        .expect("lancement du binaire subnet");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn cli_sign_puis_verify_ok() {
    let cfg = write_config();
    let input = temp_path("body.json");
    let output = temp_path("manifest.json");
    std::fs::write(&input, body_json()).unwrap();

    // sign : exit 0, enveloppe écrite.
    let (code, stdout, stderr) = run_cli(
        &cfg,
        &[
            "manifest",
            "sign",
            "--input",
            input.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
        ],
    );
    assert_eq!(code, Some(0), "sign OK: {stderr}");
    assert!(stdout.contains("manifeste signé"), "{stdout}");

    // Le fichier produit est vérifiable par la bibliothèque.
    let secret = hex::decode(SECRET_HEX).unwrap();
    let signed = SignedManifest::load(&output, &secret).expect("manifeste signé valide");
    assert_eq!(signed.manifest.cluster, "famille");
    assert_eq!(signed.manifest.members.len(), 1);

    // verify : exit 0, résumé affiché (jamais de secret).
    let (code, stdout, stderr) = run_cli(
        &cfg,
        &["manifest", "verify", "--path", output.to_str().unwrap()],
    );
    assert_eq!(code, Some(0), "verify OK: {stderr}");
    assert!(stdout.contains("valide"), "{stdout}");
    assert!(stdout.contains("nas"), "{stdout}");
}

#[test]
fn cli_verify_chemin_par_defaut_depuis_config() {
    let cfg_path = write_config();
    let manifest = temp_path("manifest-default.json");
    // La config pointe manifest_path sur ce fichier.
    let content = std::fs::read_to_string(&cfg_path).unwrap();
    let content = content.replace(
        "[[users]]",
        &format!("manifest_path = \"{}\"\n\n[[users]]", manifest.display()),
    );
    std::fs::write(&cfg_path, content).unwrap();

    let input = temp_path("body2.json");
    std::fs::write(&input, body_json()).unwrap();
    let (code, _, stderr) = run_cli(
        &cfg_path,
        &[
            "manifest",
            "sign",
            "--input",
            input.to_str().unwrap(),
            "--output",
            manifest.to_str().unwrap(),
        ],
    );
    assert_eq!(code, Some(0), "sign: {stderr}");

    // verify sans --path : lit manifest_path de la config.
    let (code, stdout, stderr) = run_cli(&cfg_path, &["manifest", "verify"]);
    assert_eq!(code, Some(0), "verify défaut: {stderr}");
    assert!(stdout.contains("valide"), "{stdout}");
}

#[test]
fn cli_verify_rejette_manifeste_altere_ou_non_signe() {
    let cfg = write_config();
    let input = temp_path("body3.json");
    let output = temp_path("manifest3.json");
    std::fs::write(&input, body_json()).unwrap();
    let (code, _, stderr) = run_cli(
        &cfg,
        &[
            "manifest",
            "sign",
            "--input",
            input.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
        ],
    );
    assert_eq!(code, Some(0), "sign: {stderr}");

    // Manifeste altéré après signature → refus.
    let mut v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&output).unwrap()).unwrap();
    v["manifest"]["members"][0]["url"] = serde_json::json!("https://evil.example.tld");
    let tampered = temp_path("tampered.json");
    std::fs::write(&tampered, serde_json::to_string(&v).unwrap()).unwrap();
    let (code, _, stderr) = run_cli(
        &cfg,
        &["manifest", "verify", "--path", tampered.to_str().unwrap()],
    );
    assert_ne!(code, Some(0), "manifeste altéré accepté !");
    assert!(stderr.contains("signature"), "{stderr}");

    // Corps non signé (pas d'enveloppe) → refus de parsing.
    let (code, _, stderr) = run_cli(
        &cfg,
        &["manifest", "verify", "--path", input.to_str().unwrap()],
    );
    assert_ne!(code, Some(0));
    assert!(
        stderr.contains("schéma") || stderr.contains("signature"),
        "{stderr}"
    );
}

#[test]
fn cli_sign_rejette_schema_invalide_et_version_inconnue() {
    let cfg = write_config();

    // Champ inconnu → schéma strict.
    let bad = temp_path("bad-schema.json");
    std::fs::write(
        &bad,
        r#"{"version": 1, "cluster": "c", "members": [], "foo": 1}"#,
    )
    .unwrap();
    let out = temp_path("out-bad.json");
    let (code, _, stderr) = run_cli(
        &cfg,
        &[
            "manifest",
            "sign",
            "--input",
            bad.to_str().unwrap(),
            "--output",
            out.to_str().unwrap(),
        ],
    );
    assert_ne!(code, Some(0));
    assert!(stderr.contains("schéma"), "{stderr}");
    assert!(
        !out.exists(),
        "aucun fichier écrit si le schéma est invalide"
    );

    // Version inconnue (signée ou non) → rejet explicite.
    let v2 = temp_path("v2.json");
    std::fs::write(
        &v2,
        r#"{"version": 99, "cluster": "c", "allow_nested": false, "members": [
            {"id": "a", "url": "https://a.example.tld", "transport": "direct",
             "service_user": "s", "credential": {"type": "api_key", "env": "E"}}
        ]}"#,
    )
    .unwrap();
    let (code, _, stderr) = run_cli(
        &cfg,
        &[
            "manifest",
            "sign",
            "--input",
            v2.to_str().unwrap(),
            "--output",
            out.to_str().unwrap(),
        ],
    );
    assert_ne!(code, Some(0));
    assert!(stderr.contains("non supportée"), "{stderr}");
}

#[test]
fn cli_config_invalide_rejette() {
    // Secret HMAC trop court → refus dès le chargement de la config.
    let cfg = temp_path("config-court.toml");
    std::fs::write(
        &cfg,
        r#"
listen_addr = "127.0.0.1:0"
database_url = "sqlite://test.db?mode=rwc"
manifest_hmac_secret = "hex:4242"
stream_token_secret = "hex:4242424242424242424242424242424242424242424242424242424242424242"
stream_token_ttl_secs = 300
scan_interval_secs = 3600

[[users]]
name = "alice"
password = "x"
"#,
    )
    .unwrap();
    let input = temp_path("body4.json");
    std::fs::write(&input, body_json()).unwrap();
    let (code, _, stderr) = run_cli(
        &cfg,
        &[
            "manifest",
            "sign",
            "--input",
            input.to_str().unwrap(),
            "--output",
            temp_path("out4.json").to_str().unwrap(),
        ],
    );
    assert_ne!(code, Some(0));
    assert!(stderr.contains("secret HMAC"), "{stderr}");
}

/// Le corps sérialisé par la lib doit être accepté tel quel par la CLI sign.
#[test]
fn cli_sign_accepte_un_body_serialise_par_la_lib() {
    let cfg = write_config();
    let body = ManifestBody {
        version: 1,
        cluster: "famille".to_string(),
        allow_nested: false,
        members: vec![subnet::registry::manifest::ManifestMember {
            id: "nas".to_string(),
            url: "https://nd.example.tld".to_string(),
            transport: subnet::registry::member::Transport::Relay,
            service_user: "subnet".to_string(),
            contact: None,
            credential: subnet::registry::manifest::CredentialRef::Password {
                env: "SUBNET_CLI_TEST_NAS_PASSWORD".to_string(),
            },
            notify: None,
        }],
    };
    let input = temp_path("body-lib.json");
    std::fs::write(&input, serde_json::to_string_pretty(&body).unwrap()).unwrap();
    let output = temp_path("manifest-lib.json");
    let (code, _, stderr) = run_cli(
        &cfg,
        &[
            "manifest",
            "sign",
            "--input",
            input.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
        ],
    );
    assert_eq!(code, Some(0), "sign body lib: {stderr}");
    let secret = hex::decode(SECRET_HEX).unwrap();
    let signed = SignedManifest::load(&output, &secret).unwrap();
    assert_eq!(
        signed.manifest.members[0].transport,
        subnet::registry::member::Transport::Relay
    );
}
