//! Tests CLI de l'issue #23 (F2) : administration du cluster sans éditer le
//! manifeste à la main —
//!
//! - `subnet members add <id> --url … --service-user … --credential-type …
//!   --credential-env …` : ajoute un membre au manifeste signé (re-signé et
//!   réécrit en place), sans démarrer le Hub ;
//! - `subnet members remove <id>` : retire le membre, re-signe, purge ses
//!   entrées de l'index (invariant §5 : pas d'orphelines) ;
//! - `subnet rescan <membre>` : rescan synchrone ciblé d'un seul membre ;
//! - `subnet index stats` : statistiques de l'index (lecture seule de la base).
//!
//! Le binaire est invoqué via `CARGO_BIN_EXE_subnet` ; les membres scannés
//! sont des stubs locaux (`spawn_stub`), les membres fictifs (add/remove)
//! ne sont jamais contactés.

use crate::common;

use std::path::Path;

use common::{
    manifest_member, pure_credential, run_cli, spawn_stub, temp_db_url, write_cli_config,
    write_signed_manifest, MANIFEST_SECRET_HEX,
};
use subnet::registry::manifest::SignedManifest;

const ENV_M1: &str = "SUBNET_F2_M1_PASSWORD";
const ENV_M2: &str = "SUBNET_F2_M2_PASSWORD";

/// Relit un manifeste signé avec le secret de test (vérifie la signature HMAC).
fn read_signed(path: &str) -> SignedManifest {
    let secret = hex::decode(MANIFEST_SECRET_HEX).unwrap();
    SignedManifest::load(Path::new(path), &secret).expect("manifeste signé valide")
}

/// `members add` : le membre est ajouté, le manifeste réécrit **reste signé et
/// vérifiable**, et `manifest verify` le relit (2 membres).
#[tokio::test]
async fn cli_members_add_resigne_et_reecrit_le_manifeste() {
    let manifest = write_signed_manifest(vec![manifest_member(
        "nas",
        "http://127.0.0.1:1",
        pure_credential(ENV_M1),
    )]);
    let cfg = write_cli_config(&manifest, &temp_db_url("f2add"), "add");

    let (code, stdout, stderr) = run_cli(
        &cfg,
        &[
            "members",
            "add",
            "nd2",
            "--url",
            "http://127.0.0.1:4534",
            "--service-user",
            "subnet",
            "--credential-type",
            "api_key",
            "--credential-env",
            "SUBNET_F2_ND2_KEY",
        ],
    )
    .await;
    assert_eq!(code, Some(0), "add: {stderr}");
    assert!(
        stdout.contains("nd2") && stdout.contains("ajouté"),
        "{stdout}"
    );

    // Le fichier réécrit reste un manifeste signé valide, à 2 membres.
    let signed = read_signed(&manifest);
    let ids: Vec<&str> = signed
        .manifest
        .members
        .iter()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(
        ids,
        ["nas", "nd2"],
        "ordre du manifeste conservé + ajout en fin"
    );
    let nd2 = &signed.manifest.members[1];
    assert_eq!(nd2.url, "http://127.0.0.1:4534");
    assert_eq!(nd2.service_user, "subnet");

    // `manifest verify` relit le manifeste modifié.
    let (code, stdout, stderr) = run_cli(&cfg, &["manifest", "verify"]).await;
    assert_eq!(code, Some(0), "verify: {stderr}");
    assert!(stdout.contains("nas") && stdout.contains("nd2"), "{stdout}");
}

/// `members add` : doublon, transport `direct` (refusé en v1, SEC-N5) et type
/// de credential inconnu sont rejetés **sans modifier** le manifeste.
#[tokio::test]
async fn cli_members_add_rejette_doublon_direct_et_type_inconnu() {
    let manifest = write_signed_manifest(vec![manifest_member(
        "nas",
        "http://127.0.0.1:1",
        pure_credential(ENV_M1),
    )]);
    let cfg = write_cli_config(&manifest, &temp_db_url("f2bad"), "bad");

    // Doublon d'id → rejet explicite.
    let (code, _, stderr) = run_cli(
        &cfg,
        &[
            "members",
            "add",
            "nas",
            "--url",
            "http://127.0.0.1:9",
            "--service-user",
            "s",
            "--credential-env",
            "E",
        ],
    )
    .await;
    assert_ne!(code, Some(0), "doublon accepté !");
    assert!(stderr.contains("déjà présent"), "{stderr}");

    // `direct` refusé en v1 (issue #58 / SEC-N5) par la validation du manifeste.
    let (code, _, stderr) = run_cli(
        &cfg,
        &[
            "members",
            "add",
            "nd2",
            "--url",
            "http://127.0.0.1:4534",
            "--service-user",
            "s",
            "--credential-env",
            "E",
            "--transport",
            "direct",
        ],
    )
    .await;
    assert_ne!(code, Some(0), "direct accepté !");
    assert!(stderr.contains("direct"), "{stderr}");

    // Type de credential inconnu → rejet par clap (valeur d'enum invalide).
    let (code, _, _) = run_cli(
        &cfg,
        &[
            "members",
            "add",
            "nd3",
            "--url",
            "http://127.0.0.1:4534",
            "--service-user",
            "s",
            "--credential-type",
            "bogus",
            "--credential-env",
            "E",
        ],
    )
    .await;
    assert_ne!(code, Some(0));

    // Le manifeste n'a pas bougé.
    assert_eq!(read_signed(&manifest).manifest.members.len(), 1);
}

/// `members remove` : re-signe le manifeste sans le membre et **purge ses
/// entrées de l'index** (invariant §5) — `index stats` retombe à 0 entrée.
#[tokio::test]
async fn cli_members_remove_resigne_et_purge_index() {
    let (url1, _s1) = spawn_stub(false).await;
    let members = vec![
        manifest_member("m1", &url1, pure_credential(ENV_M1)),
        // m2 fictif (jamais contacté : il sera `down` au sondage de santé).
        manifest_member("m2", "http://127.0.0.1:1", pure_credential(ENV_M2)),
    ];
    let manifest = write_signed_manifest(members);
    let cfg = write_cli_config(&manifest, &temp_db_url("f2rm"), "rm");

    // Scan initial via la CLI : m1 indexé (9 entrées), m2 esquivé (down).
    let (code, _, stderr) = run_cli(&cfg, &["scan"]).await;
    assert_eq!(code, Some(0), "scan: {stderr}");
    let (code, stdout, stderr) = run_cli(&cfg, &["index", "stats"]).await;
    assert_eq!(code, Some(0), "stats: {stderr}");
    assert!(stdout.contains("index global : 9 entrées"), "{stdout}");

    // Retrait de m1.
    let (code, stdout, stderr) = run_cli(&cfg, &["members", "remove", "m1"]).await;
    assert_eq!(code, Some(0), "remove: {stderr}");
    assert!(
        stdout.contains("m1") && stdout.contains("retiré"),
        "{stdout}"
    );
    assert!(stdout.contains("9 entrée(s)"), "purge affichée: {stdout}");

    // Manifeste relu : plus que m2, toujours signé.
    let signed = read_signed(&manifest);
    assert_eq!(signed.manifest.members.len(), 1);
    assert_eq!(signed.manifest.members[0].id, "m2");

    // Index purgé (invariant §5 : pas d'orphelines après départ d'un membre).
    let (code, stdout, stderr) = run_cli(&cfg, &["index", "stats"]).await;
    assert_eq!(code, Some(0), "stats: {stderr}");
    assert!(stdout.contains("index global : 0 entrées"), "{stdout}");
}

/// `members remove` sur le **dernier** membre est refusé (dernière bibliothèque
/// active, ADR 0009) ; un id inconnu est refusé ; le manifeste ne change pas.
#[tokio::test]
async fn cli_members_remove_dernier_membre_ou_inconnu_rejete() {
    let manifest = write_signed_manifest(vec![manifest_member(
        "nas",
        "http://127.0.0.1:1",
        pure_credential(ENV_M1),
    )]);
    let cfg = write_cli_config(&manifest, &temp_db_url("f2last"), "last");

    let (code, _, stderr) = run_cli(&cfg, &["members", "remove", "nas"]).await;
    assert_ne!(code, Some(0), "dernier membre retiré !");
    assert!(stderr.contains("dernière bibliothèque"), "{stderr}");

    let (code, _, stderr) = run_cli(&cfg, &["members", "remove", "inconnu"]).await;
    assert_ne!(code, Some(0), "membre inconnu retiré !");
    assert!(stderr.contains("inconnu"), "{stderr}");

    assert_eq!(read_signed(&manifest).manifest.members.len(), 1);
}

/// `subnet rescan <membre>` : rescan synchrone ciblé (m1 indexé, 9 entrées) ;
/// un membre inconnu est une erreur explicite ; `subnet index stats` reflète
/// le rescan ; `subnet members` (sans sous-commande) liste toujours les profils.
#[tokio::test]
async fn cli_rescan_membre_puis_index_stats() {
    let (url, _stub) = spawn_stub(false).await;
    let manifest =
        write_signed_manifest(vec![manifest_member("m1", &url, pure_credential(ENV_M1))]);
    let cfg = write_cli_config(&manifest, &temp_db_url("f2rescan"), "rescan");

    let (code, stdout, stderr) = run_cli(&cfg, &["rescan", "m1"]).await;
    assert_eq!(code, Some(0), "rescan: {stderr}");
    assert!(stdout.contains("rescan de m1"), "{stdout}");
    assert!(stdout.contains("9 entrées"), "{stdout}");

    // Membre inconnu → erreur explicite (code de sortie non nul).
    let (code, _, stderr) = run_cli(&cfg, &["rescan", "inconnu"]).await;
    assert_ne!(code, Some(0), "rescan d'un inconnu accepté !");
    assert!(stderr.contains("inconnu"), "{stderr}");

    // `index stats` lit la base et reflète le rescan (aucun membre contacté).
    let (code, stdout, stderr) = run_cli(&cfg, &["index", "stats"]).await;
    assert_eq!(code, Some(0), "index stats: {stderr}");
    assert!(stdout.contains("index global : 9 entrées"), "{stdout}");
    assert!(stdout.contains("m1"), "{stdout}");

    // `stats` est un alias concis de `index stats` : même sortie métier
    // (les lignes de log tracing, horodatées, sont ignorées).
    let (code, stdout_alias, stderr) = run_cli(&cfg, &["stats"]).await;
    assert_eq!(code, Some(0), "stats (alias): {stderr}");
    let sans_logs = |s: &str| {
        s.lines()
            .filter(|l| !l.starts_with('\u{1b}'))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(
        sans_logs(&stdout_alias),
        sans_logs(&stdout),
        "l'alias doit produire la même sortie"
    );

    // `members` sans sous-commande : liste des profils (comportement d'avant).
    let (code, stdout, stderr) = run_cli(&cfg, &["members"]).await;
    assert_eq!(code, Some(0), "members: {stderr}");
    assert!(stdout.contains("m1"), "{stdout}");
}
