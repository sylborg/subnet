//! Tests de l'issue #22 (F1) : journal et observabilité.
//!
//! - **Logs JSON à niveau configurable** : `SUBNET_LOG_FORMAT=json` produit
//!   des lignes JSON structurées (champs `level`, `message`, `metric`…),
//!   `RUST_LOG` fixe le niveau (`off` → aucun log) ;
//! - **Au moins une métrique par brique** : chaque brique émet un événement
//!   tagué `metric = "<brique>.<quoi>"` avec des champs numériques (latence,
//!   compteurs) — facade, client (appels membres), registry (santé),
//!   identity, index (scan), query (recherche), stream (route/relais/jeton).

mod common;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use common::{get_json, http_no_redirect, rest};

// --- Métriques par brique, capturées in-process via un subscriber JSON ---

/// Buffer partagé écrivable, utilisé comme `MakeWriter` du subscriber de test.
#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for SharedBuf {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for SharedBuf {
    type Writer = SharedBuf;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Les 6 briques de l'architecture (+ le client HTTP) émettent chacune au
/// moins un événement `metric = "..."` structuré : hub de test à 2 stubs,
/// scan complet, puis search3 + stream via la facade.
#[tokio::test]
async fn une_metrique_structuree_par_brique() {
    let buf = SharedBuf::default();
    // Subscriber JSON global vers le buffer (une seule init par process de test).
    // Niveau DEBUG : la métrique client.call des appels membres réussis est
    // émise en debug (les succès n'encombrent plus les logs INFO).
    let _ = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_ansi(false)
        .json()
        .flatten_event(true)
        .with_max_level(tracing::Level::DEBUG)
        .try_init();

    // Hub à 2 stubs, index rempli : build (identity.resolve), santé
    // (registry.health + client.call), scan (index.scan + client.call).
    let (hub, _state, _stubs) =
        common::hub_2_pure_stubs_scanned("SUBNET_F1_A", "SUBNET_F1_B", "f1").await;

    // Requête de lecture via la facade : facade.request + query.search3.
    let http = http_no_redirect();
    let body = get_json(
        &http,
        &rest(
            &hub,
            "search3",
            "query=Song&artistCount=5&albumCount=5&songCount=10",
        ),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok", "{body}");
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .expect("des morceaux");
    assert!(!songs.is_empty(), "le stub renvoie des morceaux: {body}");
    let id = songs[0]["id"].as_str().expect("id composé").to_string();

    // Flux audio : facade.request + stream.route + stream.relay + client.call.
    let resp = http
        .get(rest(&hub, "stream", &format!("id={id}")))
        .send()
        .await
        .expect("stream facade");
    assert_eq!(resp.status(), 200);

    // Toutes les lignes de log sont du JSON valide ; on collecte les `metric`.
    let raw = String::from_utf8(buf.0.lock().unwrap().clone()).unwrap();
    let mut metrics = HashSet::new();
    for line in raw.lines().filter(|l| l.starts_with('{')) {
        let v: serde_json::Value =
            serde_json::from_str(line).unwrap_or_else(|e| panic!("ligne non JSON '{line}': {e}"));
        assert!(v.get("level").is_some(), "champ level absent: {line}");
        if let Some(m) = v["metric"].as_str() {
            metrics.insert(m.to_string());
        }
    }
    for attendu in [
        "facade.request",
        "client.call",
        "registry.health",
        "identity.resolve",
        "index.scan",
        "query.search3",
        "stream.route",
        "stream.relay",
    ] {
        assert!(
            metrics.contains(attendu),
            "métrique manquante '{attendu}' ; metrics vues: {metrics:?}"
        );
    }
}

/// Critère « logs JSON à niveau configurable » côté binaire : avec
/// `SUBNET_LOG_FORMAT=json`, chaque ligne de log est un objet JSON valide
/// (level + message + champs structurés) ; avec `RUST_LOG=off`, aucun log.
#[tokio::test]
async fn cli_logs_json_et_niveau_configurable() {
    let manifest = common::write_signed_manifest(vec![common::manifest_member(
        "m1",
        "http://127.0.0.1:1",
        common::pure_credential("SUBNET_F1_CLI"),
    )]);
    let cfg = common::write_cli_config(&manifest, &common::temp_db_url("f1cli"), "f1cli");

    // JSON + niveau info : des logs JSON structurés sont émis.
    let (code, stdout, stderr) = common::run_cli_env(
        &cfg,
        &["index", "stats"],
        &[("SUBNET_LOG_FORMAT", "json"), ("RUST_LOG", "info")],
    )
    .await;
    assert_eq!(code, Some(0), "{stderr}");
    let log_lines: Vec<&str> = stdout
        .lines()
        .chain(stderr.lines())
        .filter(|l| l.starts_with('{'))
        .collect();
    assert!(
        !log_lines.is_empty(),
        "aucun log JSON émis (SUBNET_LOG_FORMAT=json): stdout={stdout} stderr={stderr}"
    );
    for l in &log_lines {
        let v: serde_json::Value =
            serde_json::from_str(l).unwrap_or_else(|e| panic!("ligne de log non JSON '{l}': {e}"));
        assert!(
            v.get("level").is_some() && v.get("message").is_some(),
            "objet JSON de log incomplet: {l}"
        );
    }

    // Niveau configurable : RUST_LOG=off -> plus aucun log.
    let (code, stdout, stderr) = common::run_cli_env(
        &cfg,
        &["index", "stats"],
        &[("SUBNET_LOG_FORMAT", "json"), ("RUST_LOG", "off")],
    )
    .await;
    assert_eq!(code, Some(0), "{stderr}");
    let reste: Vec<&str> = stdout
        .lines()
        .chain(stderr.lines())
        .filter(|l| l.starts_with('{'))
        .collect();
    assert!(
        reste.is_empty(),
        "des logs sont encore émis malgré RUST_LOG=off: {reste:?}"
    );
}
