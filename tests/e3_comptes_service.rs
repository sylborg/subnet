//! Tests dédiés de l'issue #20 ([E3] Comptes de service) — critère « aucune
//! trace de credential final dans les logs/URLs » côté facade.
//!
//! Le Hub s'authentifie auprès des membres avec le **compte de service**
//! déclaré dans le manifeste ; le credential final de l'utilisateur
//! (`p`, clair ou `enc:<hex>`) n'est jamais retransmis (issue #70) ni
//! reflété dans une réponse d'erreur. La doc de provisioning par type de
//! serveur est `docs/provisioning-comptes-service.md`.

use crate::common;

use common::{
    get_json, get_json_status, http_no_redirect, hub_scanned, manifest_member, pure_credential,
    rest_as, spawn_stub, ALICE_PASS,
};

const ENV_PUR: &str = "SUBNET_E3_TEST_PUR_PASSWORD";

/// Mauvais `p` → 401 dont le corps ne contient **aucune trace** du
/// credential fourni (ni en clair, ni en hex, ni le vrai mot de passe).
#[tokio::test]
async fn mauvais_p_renvoie_401_sans_aucune_trace_du_credential() {
    let (url, _stub) = spawn_stub(false).await;
    let members = vec![manifest_member("pur", &url, pure_credential(ENV_PUR))];
    let (hub, _state) = hub_scanned(members, "e3").await;
    let http = http_no_redirect();

    let mauvais = "mauvais-mot-de-passe";
    let auth = format!("u=alice&p=enc:{}", hex::encode(mauvais));
    let (status, body) = get_json_status(&http, &rest_as(&hub, "getArtists", "", &auth)).await;
    assert_eq!(status, 401);
    assert_eq!(body["subsonic-response"]["error"]["code"], 40);
    let texte = body.to_string();
    assert!(
        !texte.contains(mauvais),
        "le credential final a fuité dans la réponse : {texte}"
    );
    assert!(
        !texte.contains(&hex::encode(mauvais)),
        "la forme enc:hex du credential a fuité : {texte}"
    );
    assert!(
        !texte.contains(ALICE_PASS),
        "le vrai mot de passe a fuité : {texte}"
    );
}

/// Auth `u` + `p=enc:<hex>` valide → 200 sur un endpoint noyau : le Hub
/// sert la requête en s'authentifiant auprès du membre avec le compte de
/// service (jamais avec `p` — voir tests/d9_no_p_forward.rs).
#[tokio::test]
async fn auth_u_et_p_valide_fonctionne_sur_le_noyau() {
    let (url, _stub) = spawn_stub(false).await;
    let members = vec![manifest_member("pur", &url, pure_credential(ENV_PUR))];
    let (hub, _state) = hub_scanned(members, "e3-ok").await;
    let http = http_no_redirect();

    let auth = format!("u=alice&p=enc:{}", hex::encode(ALICE_PASS));
    let body = get_json(&http, &rest_as(&hub, "getArtists", "", &auth)).await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
}
