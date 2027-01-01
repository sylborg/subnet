//! Test dédié de l'issue #53 ([C6] Verrou : un seul scan en cours par membre).
//!
//! Le verrou par membre existe (`Scanner::lock_for` +
//! `tokio::sync::Mutex` par membre, `src/index/scan.rs:65-67,120-122,141-142`)
//! et est couvert unitairement (`pas_de_scans_concurrents_par_membre`). Ce
//! test couvre le critère d'intégration : `POST /notify` pendant un scan
//! en cours → un seul scan effectif par membre à un instant donné (le
//! rescan est mis en file sur le verrou ; aucun appel concurrent au membre).

use crate::common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use subnet::registry::manifest::NotifyRef;

use common::{build_state, post_notify, pure_credential, spawn_hub, spawn_stub, wait_for};

const ENV_NOTIFY: &str = "SUBNET_C6_TEST_NOTIFY";
const ENV_PUR: &str = "SUBNET_C6_TEST_PUR_PASSWORD";
const TOKEN: &str = "tok-c6-0123456789abcdef0123456789abcdef";

/// `POST /notify` pendant un scan périodique en cours → 200, et un seul
/// scan effectif par membre : `getAlbumList2` n'a jamais été appelé en
/// concurrence (`album_list2_max_in_flight == 1`).
#[tokio::test]
async fn notify_pendant_scan_en_cours_un_seul_scan_effectif_par_membre() {
    let (url, stub) = spawn_stub(false).await;
    std::env::set_var(ENV_NOTIFY, TOKEN);
    let mut m = common::manifest_member("a", &url, pure_credential(ENV_PUR));
    m.notify = Some(NotifyRef {
        env: ENV_NOTIFY.to_string(),
    });
    let state = build_state(common::config_with_members(vec![m], "c6", 3600)).await;
    state.registry.refresh_health(&state.store).await;
    let hub = spawn_hub(state.clone()).await;

    // Le membre coupe en plein scan : la page 0 de getAlbumList2 bloque.
    stub.hang_album_list2_from_offset.store(0, Ordering::SeqCst);

    // Scan « périodique » en tâche de fond.
    let s = state.clone();
    let scan_task = tokio::spawn(async move { s.scan_now().await });
    // Attendre que le scan ait démarré (page 0 reçue, bloquée 60 s).
    let st = stub.clone();
    wait_for("scan démarré (page 0 bloquée)", move || {
        !st.album_list2_offsets().is_empty()
    })
    .await;

    // /notify pendant le scan en cours → 200 ; le rescan est mis en file.
    let (status, body) = post_notify(&hub, &format!("member=a&token={TOKEN}")).await;
    assert_eq!(status, 200, "notify pendant scan → 200");
    assert_eq!(body["subsonic-response"]["status"], "ok");

    // Laisser le rescan /notify tenter de démarrer (il doit attendre le verrou).
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Un seul scan effectif par membre à un instant donné.
    assert_eq!(
        stub.album_list2_max_in_flight(),
        1,
        "C6 : /notify pendant un scan → aucun appel concurrent (verrou par membre)"
    );

    scan_task.abort();
}
