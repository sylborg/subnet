//! Conformité de la facade à la spec OpenSubsonic : enveloppe, extensions
//! annoncées, accès public à leur découverte, `download` sans `.view` et mot
//! de passe `p` en clair.

mod common;

use serde_json::{json, Value};

use common::{
    alice_auth, get_json, get_json_status, http_no_redirect, hub_open_pur_scanned, rest, ALICE_PASS,
};
use subnet::registry::member::Transport;

const ENV_OPEN: &str = "SUBNET_CONF_TEST_OPEN_API_KEY";
const ENV_PUR: &str = "SUBNET_CONF_TEST_PUR_PASSWORD";

async fn hub(tag: &str) -> String {
    hub_open_pur_scanned(ENV_OPEN, ENV_PUR, Transport::Relay, tag)
        .await
        .0
}

fn assert_identite_du_hub(body: &Value) {
    let sr = &body["subsonic-response"];
    assert_eq!(sr["type"], "subnet", "{body}");
    assert_eq!(sr["serverVersion"], env!("CARGO_PKG_VERSION"), "{body}");
    assert_eq!(sr["openSubsonic"], true, "{body}");
}

#[tokio::test]
async fn download_sans_view_sert_le_fichier() {
    let hub = hub("conf-download").await;
    let url = format!(
        "{hub}/rest/download?id=open.so-1&v=1.16.1&c=test&f=json&{}",
        alice_auth()
    );
    let resp = http_no_redirect().get(url).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert!(!resp.bytes().await.unwrap().is_empty());
}

/// `transcoding`, annoncée par le membre `open`, n'est pas servie par la
/// facade : elle n'est pas ré-annoncée.
#[tokio::test]
async fn seules_les_extensions_servies_sont_annoncees() {
    let hub = hub("conf-ext").await;
    let body = get_json(
        &http_no_redirect(),
        &rest(&hub, "getOpenSubsonicExtensions", ""),
    )
    .await;
    assert_eq!(
        body["subsonic-response"]["openSubsonicExtensions"],
        json!([
            { "name": "apiKeyAuthentication", "versions": [1] },
            { "name": "formPost", "versions": [1] },
            { "name": "songLyrics", "versions": [1, 2] },
        ])
    );
}

#[tokio::test]
async fn la_decouverte_des_extensions_est_publique() {
    let hub = hub("conf-public").await;
    let http = http_no_redirect();
    for endpoint in [
        "getOpenSubsonicExtensions",
        "getOpenSubsonicExtensions.view",
    ] {
        let (status, body) = get_json_status(&http, &format!("{hub}/rest/{endpoint}?f=json")).await;
        assert_eq!(status, 200, "{endpoint}: {body}");
        assert_eq!(body["subsonic-response"]["status"], "ok");
    }
}

/// L'accès public se limite à cet endpoint.
#[tokio::test]
async fn les_autres_routes_exigent_toujours_une_authentification() {
    let hub = hub("conf-prive").await;
    let http = http_no_redirect();
    for endpoint in ["ping", "getArtists", "download", "getStarred2", "inconnu"] {
        let (status, _) = get_json_status(&http, &format!("{hub}/rest/{endpoint}?f=json")).await;
        assert_eq!(status, 401, "{endpoint}");
    }
}

#[tokio::test]
async fn l_enveloppe_porte_l_identite_du_hub_sur_succes_et_echec() {
    let hub = hub("conf-enveloppe").await;
    let http = http_no_redirect();
    assert_identite_du_hub(&get_json(&http, &rest(&hub, "getArtists", "")).await);
    let (status, refus) = get_json_status(&http, &format!("{hub}/rest/ping?f=json")).await;
    assert_eq!(status, 401);
    assert_identite_du_hub(&refus);
}

/// `p` : en clair ou en hexadécimal préfixé `enc:`.
#[tokio::test]
async fn mot_de_passe_p_en_clair_accepte_et_mauvais_refuse() {
    let hub = hub("conf-p").await;
    let http = http_no_redirect();
    let ping = |p: &str| format!("{hub}/rest/ping?f=json&u=alice&p={p}");
    let (status, body) = get_json_status(&http, &ping(ALICE_PASS)).await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = get_json_status(&http, &ping("mauvais")).await;
    assert_eq!(status, 401);
    assert_eq!(body["subsonic-response"]["error"]["code"], 40);
}
