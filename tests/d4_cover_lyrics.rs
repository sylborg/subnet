//! Tests dédiés de l'issue #16 ([D4] Pochettes et métadonnées) :
//! - `getCoverArt` routé via le **routeur de flux** vers le membre retenu
//!   (302 signée si `direct`, relais via le Hub si `relay`) — le membre
//!   retenu est l'occurrence représentative du groupe (index), avec bascule
//!   si le membre propriétaire est down, et repli sur le propriétaire si
//!   l'id est hors index ;
//! - `getLyrics` (extension OpenSubsonic) servie **seulement si un membre
//!   sain l'annonce** — sinon 501/code 0 propre et aucun appel vers les
//!   membres.

mod common;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use subnet::app::AppState;
use subnet::registry::member::Transport;
use subnet::subsonic_stub;

use common::{
    auth_q, build_state, config_with_members, get_json, get_json_status, http_no_redirect,
    manifest_member_transport, open_credential, pure_credential, spawn_hub, spawn_stub, ALICE_PASS,
};

const ENV_OPEN: &str = "SUBNET_D4_TEST_OPEN_API_KEY";
const ENV_PUR: &str = "SUBNET_D4_TEST_PUR_PASSWORD";

/// Hub à 2 membres : `open` (stub OpenSubsonic, direct) + `pur` (stub
/// Subsonic pur, relay), index rempli, facade lancée.
async fn hub_2_membres(
    transport_pur: Transport,
) -> (
    String,
    AppState,
    Arc<subsonic_stub::StubState>,
    Arc<subsonic_stub::StubState>,
) {
    let (url_open, stub_open) = spawn_stub(true).await;
    let (url_pur, stub_pur) = spawn_stub(false).await;
    let members = vec![
        manifest_member_transport(
            "open",
            &url_open,
            Transport::Direct,
            open_credential(ENV_OPEN),
        ),
        manifest_member_transport("pur", &url_pur, transport_pur, pure_credential(ENV_PUR)),
    ];
    let state = build_state(config_with_members(members, "d4", 30)).await;
    state.registry.refresh_health(&state.store).await;
    state.scan_now().await.expect("scan initial");
    let hub = spawn_hub(state.clone()).await;
    (hub, state, stub_open, stub_pur)
}

/// `getCoverArt` sur un membre `direct` : 302 signée vers le membre retenu
/// (occurrence représentative), le client suit et obtient le PNG.
#[tokio::test]
async fn get_cover_art_membre_direct_renvoie_302_signee_puis_le_png() {
    let (hub, _state, stub_open, _stub_pur) = hub_2_membres(Transport::Relay).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    let resp = http
        .get(format!(
            "{hub}/rest/getCoverArt?id=open.al-1&size=300&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 307, "302 signée vers le membre direct");
    let location = resp
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let _ = &stub_open;
    assert!(
        location.contains("/rest/getCoverArt"),
        "Location vers getCoverArt du membre: {location}"
    );
    assert!(
        location.contains("id=al-1"),
        "id local transmis: {location}"
    );
    assert!(location.contains("size=300"), "size transmis: {location}");
    assert!(
        location.contains("subnetToken="),
        "jeton HMAC embarqué: {location}"
    );

    // Le client suit la 302 : le stub authentifie le compte de service et
    // renvoie le PNG.
    let resp = http.get(&location).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    let bytes = resp.bytes().await.unwrap();
    assert!(bytes.starts_with(b"\x89PNG"), "cover PNG renvoyée");
}

/// `getCoverArt` sur un membre `relay` (seul membre du cluster) : le Hub
/// relaye la pochette (200 binaire, pas de 302).
#[tokio::test]
async fn get_cover_art_membre_relay_est_relaye_par_le_hub() {
    let (url_pur, _stub_pur) = spawn_stub(false).await;
    let members = vec![manifest_member_transport(
        "pur",
        &url_pur,
        Transport::Relay,
        pure_credential(ENV_PUR),
    )];
    let state = build_state(config_with_members(members, "d4-relay", 30)).await;
    state.registry.refresh_health(&state.store).await;
    state.scan_now().await.unwrap();
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    let resp = http
        .get(format!(
            "{hub}/rest/getCoverArt?id=pur.al-2&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        200,
        "relais : la pochette est servie par le Hub"
    );
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    let bytes = resp.bytes().await.unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
}

/// Bascule : le membre propriétaire de la pochette tombe (`down`) →
/// `getCoverArt` bascule sur l'occurrence représentative restante (l'autre
/// membre), aucun appel au membre down.
#[tokio::test]
async fn get_cover_art_bascule_sur_lautre_membre_si_le_proprietaire_est_down() {
    let (hub, state, stub_open, _stub_pur) = hub_2_membres(Transport::Relay).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    // `open` tombe : la pochette al-1 (présente sur open et pur) bascule sur pur.
    stub_open.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let calls_open = stub_open.called_endpoints().len();

    let resp = http
        .get(format!(
            "{hub}/rest/getCoverArt?id=open.al-1&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    // pur est en relay → le Hub relaye la pochette de pur.
    assert_eq!(resp.status(), 200, "bascule sur l'autre membre (relay)");
    assert_eq!(resp.headers().get("content-type").unwrap(), "image/png");
    assert_eq!(
        stub_open.called_endpoints().len(),
        calls_open,
        "aucun appel au membre down"
    );
}

/// Id hors index (pas de scan) : repli sur le membre propriétaire → 302.
#[tokio::test]
async fn get_cover_art_hors_index_repli_sur_le_proprietaire() {
    let (url_open, _s1) = spawn_stub(true).await;
    let members = vec![common::manifest_member(
        "open",
        &url_open,
        open_credential(ENV_OPEN),
    )];
    let state = build_state(config_with_members(members, "d4-hors-index", 30)).await;
    state.registry.refresh_health(&state.store).await;
    // PAS de scan : l'index est vide.
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    let resp = http
        .get(format!(
            "{hub}/rest/getCoverArt?id=open.al-1&v=1.16.1&c=test&f=json&{auth}"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        307,
        "hors index : repli propriétaire → 302 signée"
    );
    let location = resp
        .headers()
        .get("location")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(location.contains("/rest/getCoverArt") && location.contains("id=al-1"));
}

/// `getLyrics` couverte (membre `open` annonce `lyrics`) : proxy vers le
/// membre qui l'annonce, réponse ok avec les paroles.
#[tokio::test]
async fn get_lyrics_servie_quand_un_membre_l_annonce() {
    let (hub, _state, _stub_open, _stub_pur) = hub_2_membres(Transport::Relay).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    let body = get_json(
        &http,
        &format!("{hub}/rest/getLyrics.view?id=open.so-1&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
    assert_eq!(
        body["subsonic-response"]["lyrics"]["value"],
        "paroles de test du stub"
    );
    assert_eq!(body["subsonic-response"]["lyrics"]["title"], "Love Song");

    // Même un id porté par le membre pur est servi via le membre open
    // (premier membre sain qui annonce lyrics).
    let body = get_json(
        &http,
        &format!("{hub}/rest/getLyrics.view?id=pur.so-4&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(body["subsonic-response"]["status"], "ok");
}

/// `getLyrics` non couverte (cluster 100% Subsonic pur) : 501/code 0 propre,
/// et **aucun appel** getLyrics vers le membre.
#[tokio::test]
async fn get_lyrics_non_couverte_renvoie_501_propre_sans_appel_membre() {
    let (url_pur, stub_pur) = spawn_stub(false).await;
    let members = vec![common::manifest_member(
        "pur",
        &url_pur,
        pure_credential(ENV_PUR),
    )];
    let state = build_state(config_with_members(members, "d4-pur", 30)).await;
    state.registry.refresh_health(&state.store).await;
    let hub = spawn_hub(state).await;
    let http = http_no_redirect();
    let auth = auth_q("alice", ALICE_PASS);

    let (status, body) = get_json_status(
        &http,
        &format!("{hub}/rest/getLyrics.view?id=pur.so-1&v=1.16.1&c=test&f=json&{auth}"),
    )
    .await;
    assert_eq!(status, 501, "non supporté → 501");
    assert_eq!(body["subsonic-response"]["status"], "failed");
    assert_eq!(body["subsonic-response"]["error"]["code"], 0);
    assert!(
        !stub_pur
            .called_endpoints()
            .contains(&"getLyrics".to_string()),
        "aucun appel getLyrics vers le membre: {:?}",
        stub_pur.called_endpoints()
    );
}
