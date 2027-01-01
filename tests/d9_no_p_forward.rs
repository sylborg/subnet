//! Test dédié de l'issue #70 ([D9][SEC] getLyrics retransmet le mot de passe
//! final « p » au membre) : le paramètre `p` (mot de passe de l'utilisateur
//! final, clair ou `enc:<hex>`) n'est **jamais** forwardé à un membre —
//! invariant §3 (pas de retransmission des credentials finaux). Seuls les
//! credentials du **compte de service** partent vers le membre.

use crate::common;

use common::{
    get_json, http_no_redirect, hub_scanned, manifest_member, open_credential, rest_as, spawn_stub,
    ALICE_PASS,
};

const ENV_OPEN: &str = "SUBNET_D9_TEST_OPEN_API_KEY";

/// `getLyrics` authentifié par `u` + `p=enc:<hex>` : la requête reçue par le
/// membre ne contient pas `p` (ni `s`/`t` de l'utilisateur final).
#[tokio::test]
async fn get_lyrics_auth_u_et_p_ne_forward_pas_p_au_membre() {
    let (url, stub) = spawn_stub(true).await;
    let members = vec![manifest_member("open", &url, open_credential(ENV_OPEN))];
    let (hub, _state) = hub_scanned(members, "d9").await;
    let http = http_no_redirect();

    // Auth legacy par mot de passe hex-encodé (comme Ultrasonic).
    let auth_p = format!("u=alice&p=enc:{}", hex::encode(ALICE_PASS));
    let body = get_json(
        &http,
        &rest_as(&hub, "getLyricsBySongId", "id=open.so-1", &auth_p),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");

    // La requête getLyricsBySongId reçue par le membre ne contient aucun
    // credential de l'utilisateur final.
    let (_, params) = stub
        .received()
        .into_iter()
        .rev()
        .find(|(ep, _)| ep == "getLyricsBySongId")
        .expect("getLyricsBySongId appelé par le Hub");
    assert!(
        !params.contains_key("p"),
        "p forwardé au membre : {params:?}"
    );
    assert!(
        !params.contains_key("s"),
        "s forwardé au membre : {params:?}"
    );
    assert!(
        !params.contains_key("t"),
        "t forwardé au membre : {params:?}"
    );
    assert!(
        params.get("u").map(String::as_str) != Some("alice"),
        "u de l'utilisateur final forwardé : {params:?}"
    );
    // L'id a bien été décomposé en id local.
    assert_eq!(params.get("id").map(String::as_str), Some("so-1"));
}
