//! ADR 0008 : rapatriement d'un album. Le membre source est un petit serveur
//! local dont les téléchargements sont contrôlés par le test.

use crate::common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;
use subnet::app::AppState;
use subnet::domain::{ComposedId, LocalId, MemberId};
use subnet::fetch::{self, Action};
use subnet::index::model::{EntryKind, IndexEntry, MatchStatus};

const SONG: &[u8] = b"0123456789";

#[derive(Clone, Copy)]
enum Download {
    Whole,
    /// La première réponse s'arrête à mi-fichier ; la suite est servie par `Range`.
    CutOnce,
    AlwaysShort,
}

struct Source {
    mode: Download,
    downloads: AtomicUsize,
}

async fn album() -> Json<serde_json::Value> {
    let song = |id: &str, track: i64, title: &str| json!({"id": id, "title": title, "track": track, "suffix": "flac", "size": SONG.len()});
    Json(
        json!({"subsonic-response": {"status": "ok", "version": "1.16.1", "album": {
            "id": "al", "name": "Disque/1", "artist": "..",
            "song": [song("s1", 1, "Déjà là"), song("s2", 2, "Manquant")],
        }}}),
    )
}

async fn download(
    State(source): State<Arc<Source>>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    assert_eq!(params["id"], "s2", "seul le morceau manquant est demandé");
    let call = source.downloads.fetch_add(1, Ordering::SeqCst);
    match source.mode {
        Download::Whole => SONG.into_response(),
        Download::AlwaysShort => SONG[..3].into_response(),
        Download::CutOnce if call == 0 => SONG[..4].into_response(),
        Download::CutOnce => {
            assert_eq!(headers[header::RANGE], "bytes=4-");
            (
                StatusCode::PARTIAL_CONTENT,
                [(header::CONTENT_RANGE, "bytes 4-9/10")],
                &SONG[4..],
            )
                .into_response()
        }
    }
}

struct Setup {
    state: AppState,
    source: Arc<Source>,
    dest: PathBuf,
}

/// Membre source `m1`, bibliothèque de destination `m2` qui a déjà le morceau 1.
async fn setup(tag: &str, mode: Download) -> Setup {
    let source = Arc::new(Source {
        mode,
        downloads: AtomicUsize::new(0),
    });
    let app = Router::new()
        .route("/rest/getAlbum.view", get(album))
        .route("/rest/download", get(download))
        .with_state(source.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let env = format!("SUBNET_FETCH_{tag}");
    let members = vec![
        common::manifest_member("m1", &url, common::pure_credential(&env)),
        common::manifest_member("m2", "http://127.0.0.1:1", common::pure_credential(&env)),
    ];
    let (_, state) = common::hub_fresh(members, tag).await;
    for (member, local, title) in [
        ("m1", "s1", "Déjà là"),
        ("m1", "s2", "Manquant"),
        ("m2", "x1", "Déjà là"),
    ] {
        let entry = IndexEntry {
            kind: EntryKind::Track,
            mbid: None,
            member: MemberId(member.into()),
            local_id: LocalId(local.into()),
            parent_local_id: None,
            title: title.into(),
            artist: "A".into(),
            album: "D".into(),
            year: None,
            match_status: MatchStatus::Heuristic,
            entry_key: String::new(),
            score: None,
            media: Default::default(),
        };
        state.store.upsert(&entry, "s").await.unwrap();
    }
    let dest = common::temp_path(tag);
    std::fs::create_dir_all(&dest).unwrap();
    Setup {
        state,
        source,
        dest,
    }
}

async fn plan(s: &Setup) -> fetch::Plan {
    let album: ComposedId = "m1.al".parse().unwrap();
    fetch::plan(&s.state, &album, &MemberId("m2".into()), &s.dest)
        .await
        .unwrap()
}

/// Artiste `..` et album `Disque/1` : assainis.
fn copied_file(dest: &Path) -> PathBuf {
    dest.join("_/Disque_1/02 - Manquant.flac")
}

#[tokio::test]
async fn l_apercu_n_ecrit_rien_et_ecarte_ce_qui_est_deja_la() {
    let s = setup("apercu", Download::Whole).await;
    let plan = plan(&s).await;

    assert_eq!(
        plan.items[0].action,
        Action::Owned("m2.x1".parse().unwrap())
    );
    assert_eq!(plan.items[1].action, Action::Copy);
    assert_eq!(s.dest.join(&plan.items[1].path), copied_file(&s.dest));
    assert_eq!(std::fs::read_dir(&s.dest).unwrap().count(), 0);
}

#[tokio::test]
async fn la_copie_est_entiere_et_relancer_ne_retelecharge_pas() {
    let s = setup("copie", Download::Whole).await;

    assert_eq!(fetch::apply(&s.state, &plan(&s).await).await.unwrap(), 1);
    assert_eq!(std::fs::read(copied_file(&s.dest)).unwrap(), SONG);
    assert_eq!(plan(&s).await.items[1].action, Action::Present);
}

#[tokio::test]
async fn un_fichier_different_du_meme_nom_n_est_pas_ecrase() {
    let s = setup("homonyme", Download::Whole).await;
    let existing = copied_file(&s.dest);
    std::fs::create_dir_all(existing.parent().unwrap()).unwrap();
    std::fs::write(&existing, b"autre").unwrap();

    fetch::apply(&s.state, &plan(&s).await).await.unwrap();

    assert_eq!(std::fs::read(&existing).unwrap(), b"autre");
    let second = existing.with_file_name("02 - Manquant (2).flac");
    assert_eq!(std::fs::read(second).unwrap(), SONG);
}

#[tokio::test]
async fn un_transfert_coupe_reprend_ou_il_s_est_arrete() {
    let s = setup("reprise", Download::CutOnce).await;

    fetch::apply(&s.state, &plan(&s).await).await.unwrap();

    assert_eq!(std::fs::read(copied_file(&s.dest)).unwrap(), SONG);
    assert_eq!(s.source.downloads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn un_echec_ne_laisse_ni_fichier_ni_dossier() {
    let s = setup("echec", Download::AlwaysShort).await;

    assert!(fetch::apply(&s.state, &plan(&s).await).await.is_err());

    assert_eq!(std::fs::read_dir(&s.dest).unwrap().count(), 0);
}

/// La commande : un texte liste les albums d'ailleurs ; leur id donne l'aperçu.
#[tokio::test]
async fn cli_fetch_cherche_puis_montre_l_apercu() {
    let s = setup("cli", Download::Whole).await;
    let album = IndexEntry {
        kind: EntryKind::Album,
        mbid: None,
        member: MemberId("m1".into()),
        local_id: LocalId("al".into()),
        parent_local_id: None,
        title: "Disque".into(),
        artist: "A".into(),
        album: "Disque".into(),
        year: None,
        match_status: MatchStatus::Heuristic,
        entry_key: String::new(),
        score: None,
        media: Default::default(),
    };
    s.state.store.upsert(&album, "s").await.unwrap();
    let config = common::write_cli_config(
        &s.state.config.manifest_path,
        &s.state.config.database_url,
        "fetch-cli",
    );
    let dest = s.dest.to_str().unwrap();

    let (code, out, err) = common::run_cli(
        &config,
        &["fetch", "Disque", "--home", "m2", "--dest", dest],
    )
    .await;
    assert_eq!(code, Some(0), "{err}");
    assert!(out.contains("m1.al  A — Disque"), "{out}");

    let (code, out, err) =
        common::run_cli(&config, &["fetch", "m1.al", "--home", "m2", "--dest", dest]).await;
    assert_eq!(code, Some(0), "{err}");
    assert!(out.contains("déjà chez toi Déjà là (m2.x1)"), "{out}");
    assert!(out.contains("1 fichier(s) à copier"), "{out}");
    assert!(out.contains("aperçu seulement"), "{out}");
}
