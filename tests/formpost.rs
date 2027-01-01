//! Extension OpenSubsonic `formPost` : la facade la ré-annonce dès qu'un
//! membre sain l'annonce (union des capacités, cf. `d5_capabilities`), elle
//! doit donc accepter un POST `application/x-www-form-urlencoded` dont les
//! paramètres (credentials compris) sont dans le corps — et y répondre
//! exactement comme au GET équivalent (invariant §4 : une capacité annoncée
//! est servie).

use crate::common;

use serde_json::Value;

use common::{alice_auth, http_no_redirect, hub_scanned, manifest_member, pure_credential};

const ENV_NAS_PASSWORD: &str = "SUBNET_FORMPOST_TEST_NAS_PASSWORD";

/// Hub à un membre (stub Subsonic pur), index rempli.
async fn hub() -> String {
    let (stub_url, _stub) = common::spawn_stub(false).await;
    let (hub, _state) = hub_scanned(
        vec![manifest_member(
            "nas",
            &stub_url,
            pure_credential(ENV_NAS_PASSWORD),
        )],
        "formpost",
    )
    .await;
    hub
}

/// POST formulaire sur `{hub}/rest/{endpoint}.view{query}` : (status, body).
async fn post_form(hub: &str, endpoint: &str, query: &str, form: &str) -> (u16, Value) {
    let resp = http_no_redirect()
        .post(format!("{hub}/rest/{endpoint}.view{query}"))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form.to_string())
        .send()
        .await
        .unwrap();
    let status = resp.status().as_u16();
    (status, resp.json().await.unwrap())
}

#[tokio::test]
async fn post_form_avec_tous_les_parametres_dans_le_corps_est_servi_comme_le_get() {
    let hub = hub().await;
    let form = format!("query=love&v=1.16.1&c=test&f=json&{}", alice_auth());

    let (status, body) = post_form(&hub, "search3", "", &form).await;

    assert_eq!(status, 200, "{body}");
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap();
    assert_eq!(songs[0]["title"], "Love Song");
}

#[tokio::test]
async fn post_form_combine_parametres_de_la_query_et_du_corps() {
    let hub = hub().await;
    let query = format!("?v=1.16.1&c=test&f=json&{}", alice_auth());

    let (status, body) = post_form(&hub, "search3", &query, "query=love").await;

    assert_eq!(status, 200, "{body}");
    let songs = body["subsonic-response"]["searchResult3"]["song"]
        .as_array()
        .unwrap();
    assert_eq!(songs[0]["title"], "Love Song");
}

#[tokio::test]
async fn post_form_sans_credentials_renvoie_401_code_40() {
    let hub = hub().await;

    let (status, body) = post_form(&hub, "ping", "", "v=1.16.1&c=test&f=json").await;

    assert_eq!(status, 401);
    assert_eq!(body["subsonic-response"]["error"]["code"], 40);
}

#[tokio::test]
async fn post_form_sur_endpoint_inconnu_renvoie_erreur_subsonic_et_non_401() {
    let hub = hub().await;
    let form = format!("v=1.16.1&c=test&f=json&{}", alice_auth());

    let (status, body) = post_form(&hub, "getChatMessages", "", &form).await;

    assert_eq!(status, 501, "credentials du corps vus par le fallback");
    assert_eq!(body["subsonic-response"]["status"], "failed");
    assert_eq!(body["subsonic-response"]["error"]["code"], 0);
}
