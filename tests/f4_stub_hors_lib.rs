//! Tests de l'issue #59 (F4) : le stub Subsonic (fixture de test,
//! ~1300 lignes) ne fait **plus partie de la lib de production** — il vit
//! dans la crate de test `subnet-stub` (dev-dependency), hors du binaire livré.
//!
//! Critères :
//! - le binaire `subnet` ne contient plus le stub (constat 19 de l'ADR 0003) ;
//! - les tests d'intégration continuent de l'utiliser (via `subnet_stub`).

/// Le binaire `subnet` (même en debug, où les symboles et chemins de sources
/// sont embarqués) ne doit plus contenir aucune référence au module
/// `subsonic_stub`.
#[test]
fn le_binaire_subnet_ne_contient_plus_le_stub() {
    let bin = std::fs::read(env!("CARGO_BIN_EXE_subnet")).expect("lecture du binaire subnet");
    let needle = b"subsonic_stub";
    assert!(
        !bin.windows(needle.len()).any(|w| w == needle),
        "le binaire subnet contient encore le stub (module subsonic_stub)"
    );
}

/// Les tests d'intégration continuent d'utiliser le stub, déplacé dans la
/// crate de test `subnet-stub` : spawn + ping réel du stub.
#[tokio::test]
async fn le_stub_reste_utilisable_depuis_les_tests() {
    use std::net::SocketAddr;
    let (url, _state) =
        subnet_stub::spawn_with(SocketAddr::from(([127, 0, 0, 1], 0)), "stub-password", true).await;
    let http = reqwest::Client::new();
    let resp = http
        .get(format!(
            "{url}/rest/ping.view?f=json&v=1.16.1&c=test&u=subnet&apiKey=stub-password"
        ))
        .send()
        .await
        .expect("ping du stub");
    let body: serde_json::Value = resp.json().await.expect("json");
    assert_eq!(body["subsonic-response"]["status"], "ok", "{body}");
}
