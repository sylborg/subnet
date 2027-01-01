//! Tests d'intégration de l'issue #10 ([C2] Réconciliation MBID) :
//! dédoublonner par `musicBrainzId`, fallback heuristique (titre/artiste/année
//! normalisés) avec score et statut « match faible », aucune fusion destructive
//! (provenance requêtable).
//!
//! Couvre les critères de l'issue :
//! - doublons inter-membres réconciliés par MBID (`search3` dédoublonné,
//!   `find_by_mbid` = toutes les occurrences) ;
//! - MBID absent : match heuristique normalisé (même groupe), et match faible
//!   marqué `weak_match` avec son score quand le score est sous le seuil ;
//! - aucune fusion destructive : chaque occurrence garde sa ligne
//!   `(member, local_id)`, la provenance est requêtable (`occurrences_of`,
//!   `content_group`, `find_by_composed`).

use crate::common;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use subnet::app::AppState;
use subnet::domain::{ComposedId, LocalId, MemberId, MusicBrainzId};
use subnet::index::{IndexEntry, MatchStatus};

use common::{build_state, config_with_members, pure_credential, spawn_stub};

const ENV_A: &str = "SUBNET_C2_TEST_A_PASSWORD";
const ENV_B: &str = "SUBNET_C2_TEST_B_PASSWORD";

/// Hub à 2 membres : deux stubs Subsonic purs avec le **même catalogue en
/// dur** — `so-1` porte le MBID `mbid-song-1` des deux côtés (doublon
/// inter-membres), `so-2` « Song Sans Mbid » n'a pas de MBID des deux côtés.
async fn hub_2_instances() -> (
    AppState,
    Arc<subnet_stub::StubState>,
    Arc<subnet_stub::StubState>,
) {
    let (url_a, stub_a) = spawn_stub(false).await;
    let (url_b, stub_b) = spawn_stub(false).await;
    let members = vec![
        common::manifest_member("m1", &url_a, pure_credential(ENV_A)),
        common::manifest_member("m2", &url_b, pure_credential(ENV_B)),
    ];
    let cfg = config_with_members(members, "c2", 3600);
    let state = build_state(cfg).await;
    state.registry.refresh_health(&state.store).await;
    (state, stub_a, stub_b)
}

fn id(member: &str, local: &str) -> ComposedId {
    ComposedId::new(MemberId(member.into()), LocalId(local.into()))
}

/// Critère « doublons inter-membres réconciliés par MBID » : le même MBID sur
/// deux membres forme un seul groupe de réconciliation ; `search3` ne renvoie
/// qu'une occurrence (la représentative), `find_by_mbid` renvoie les deux.
#[tokio::test]
async fn doublons_inter_membres_reconciliés_par_mbid() {
    let (state, _a, _b) = hub_2_instances().await;
    state.scan_now().await.expect("scan initial");

    // so-1 = "Love Song" avec mbid-song-1, présent sur m1 et m2.
    let mbid = MusicBrainzId("mbid-song-1".into());
    let occ = state.store.find_by_mbid(&mbid).await.unwrap();
    assert_eq!(occ.len(), 2, "deux occurrences du même MBID");
    assert!(occ.iter().all(|e| e.match_status == MatchStatus::ExactMbid));
    assert!(occ.iter().all(|e| e.score.is_none()));
    assert!(occ
        .iter()
        .all(|e| e.entry_key == "mbid:mbid-song-1" && !e.entry_key.is_empty()));

    // search3 dédoublonne : un seul morceau pour "Love" (l'occurrence
    // représentative = premier membre du manifeste, tous deux up).
    let res = state.query.search3("Love", 10, 10, 10).await.unwrap();
    assert_eq!(res.songs.len(), 1, "doublon MBID dédoublonné dans search3");
    assert_eq!(res.songs[0].member, MemberId("m1".into()));
    assert_eq!(res.songs[0].local_id, LocalId("so-1".into()));
}

/// Critère « MBID absent : match heuristique » : sans MBID, deux occurrences
/// de même titre/artiste/année **normalisés** partagent la même clé
/// heuristique et sont dédoublonnées à la lecture.
#[tokio::test]
async fn mbid_absent_match_heuristique_normalise_et_deduplique() {
    let (state, _a, _b) = hub_2_instances().await;
    state.scan_now().await.expect("scan initial");
    // Rescan : au premier scan, l'occurrence du membre scanné en premier
    // n'a pas encore de candidat inter-membres en base (score None) ; au
    // rescan, chaque membre trouve l'autre -> les deux occurrences scorées.
    // (Déterministe : scan_all suit l'ordre du manifeste.)
    state.scan_now().await.expect("rescan");

    // so-2 = "Song Sans Mbid" (pas de MBID), identique sur m1 et m2 (année 2020).
    let occ_m1 = state
        .store
        .find_by_composed(&id("m1", "so-2"))
        .await
        .unwrap();
    let occ_m2 = state
        .store
        .find_by_composed(&id("m2", "so-2"))
        .await
        .unwrap();
    assert_eq!(occ_m1.len(), 1);
    assert_eq!(occ_m2.len(), 1);
    let (e1, e2) = (&occ_m1[0], &occ_m2[0]);
    assert!(e1.mbid.is_none() && e2.mbid.is_none());
    assert_eq!(
        e1.entry_key, e2.entry_key,
        "même clé heuristique normalisée (titre/artiste/année)"
    );
    assert!(e1
        .entry_key
        .starts_with("heur:song sans mbid|artiste a|2020"));
    assert_eq!(e1.match_status, MatchStatus::Heuristic);
    assert_eq!(e2.match_status, MatchStatus::Heuristic);
    assert!(
        e1.score.is_some_and(|s| s >= 0.99),
        "score ~1.0 sur champs identiques, score = {:?}",
        e1.score
    );

    // search3 dédoublonne aussi par la clé heuristique.
    let res = state.query.search3("Song Sans", 10, 10, 10).await.unwrap();
    assert_eq!(res.songs.len(), 1, "doublon heuristique dédoublonné");
    assert_eq!(res.songs[0].local_id, LocalId("so-2".into()));
}

/// Critère « match heuristique marqué 'match faible' » : sans MBID, un
/// candidat de même titre/artiste mais d'**année différente** a un score
/// sous le seuil → statut `weak_match`, score tracé (mode dégradé, invariant
/// §5). La normalisation (casse/accents/ponctuation) ne change pas le match.
#[tokio::test]
async fn match_heuristique_faible_marque_weak_match_avec_score() {
    let (state, _a, _b) = hub_2_instances().await;
    let mk = |member: &str, local: &str, title: &str, artist: &str, year: Option<i64>| IndexEntry {
        kind: subnet::index::EntryKind::Track,
        mbid: None,
        member: MemberId(member.into()),
        local_id: LocalId(local.into()),
        parent_local_id: None,
        title: title.into(),
        artist: artist.into(),
        album: "Al".into(),
        year,
        match_status: MatchStatus::Heuristic,
        entry_key: String::new(),
        score: None,
        media: Default::default(),
    };

    // Entrée isolée (aucun candidat) : mode dégradé nominal, pas de score.
    state
        .store
        .upsert(
            &mk("m1", "x-1", "Love Song", "Artiste A", Some(2020)),
            "scan-c2",
        )
        .await
        .unwrap();
    let lue = state
        .store
        .find_by_composed(&id("m1", "x-1"))
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(lue.match_status, MatchStatus::Heuristic);
    assert_eq!(lue.score, None);

    // Même titre/artiste, année différente : score 0.8 < seuil → weak_match.
    state
        .store
        .upsert(
            &mk("m2", "x-2", "Love Song", "Artiste A", Some(1999)),
            "scan-c2",
        )
        .await
        .unwrap();
    let lue2 = state
        .store
        .find_by_composed(&id("m2", "x-2"))
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(
        lue2.match_status,
        MatchStatus::WeakMatch,
        "match faible tracé"
    );
    assert!(
        (lue2.score.unwrap() - 0.8).abs() < 1e-9,
        "score tracé = 0.8 (années différentes), reçu {:?}",
        lue2.score
    );
    // Le match faible n'est PAS fusionné : clé propre (année incluse).
    assert_ne!(lue.entry_key, lue2.entry_key);

    // Casse/accents/ponctuation différents, même année : normalisés identiques
    // → même clé, score 1.0, heuristic (pas de weak match).
    state
        .store
        .upsert(
            &mk("m2", "x-3", "LÖVE song!", "ARTISTE a", Some(2020)),
            "scan-c2",
        )
        .await
        .unwrap();
    let lue3 = state
        .store
        .find_by_composed(&id("m2", "x-3"))
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(lue3.entry_key, lue.entry_key, "normalisation identique");
    assert_eq!(lue3.match_status, MatchStatus::Heuristic);
    assert!((lue3.score.unwrap() - 1.0).abs() < 1e-9);
}

/// Critère « aucune fusion destructive : provenance requêtable » : après scan
/// de 2 membres, les 10 occurrences restent des lignes distinctes ; le groupe
/// d'un contenu est requêtable avec toutes ses provenances.
#[tokio::test]
async fn aucune_fusion_destructive_provenance_requetable() {
    let (state, _a, _b) = hub_2_instances().await;
    state.scan_now().await.expect("scan initial");

    // Aucune fusion : 5 + 5 = 10 lignes, pas 5 groupes aplatis.
    assert_eq!(state.store.count().await.unwrap(), 18); // 2 membres x (5 morceaux + 2 albums + 2 artistes)

    // Provenance requêtable : toutes les occurrences du contenu de m1.so-1.
    let occ = state
        .query
        .occurrences_of(&id("m1", "so-1"), subnet::index::EntryKind::Track)
        .await
        .unwrap();
    assert_eq!(occ.len(), 2, "m1.so-1 et m2.so-1, même MBID");
    assert!(occ
        .iter()
        .any(|e| e.member.0 == "m1" && e.local_id.0 == "so-1"));
    assert!(occ
        .iter()
        .any(|e| e.member.0 == "m2" && e.local_id.0 == "so-1"));

    // Groupe complet : statut exact_mbid, score None, 2 occurrences.
    let group = state
        .query
        .content_group(&id("m1", "so-1"), subnet::index::EntryKind::Track)
        .await
        .unwrap()
        .expect("groupe présent");
    assert_eq!(group.status, MatchStatus::ExactMbid);
    assert_eq!(group.mbid, Some(MusicBrainzId("mbid-song-1".into())));
    assert_eq!(group.score, None);
    assert_eq!(group.occurrences.len(), 2);

    // Chaque occurrence reste requêtable individuellement (pas d'orphelin,
    // pas d'ID nu) — et le groupe heuristique de so-2 aussi.
    assert_eq!(
        state
            .store
            .find_by_composed(&id("m2", "so-1"))
            .await
            .unwrap()
            .len(),
        1
    );
    let occ_h = state
        .query
        .occurrences_of(&id("m2", "so-2"), subnet::index::EntryKind::Track)
        .await
        .unwrap();
    assert_eq!(occ_h.len(), 2, "groupe heuristique des deux membres");

    // ID inconnu de l'index : erreur typée, pas de panic.
    assert!(state
        .query
        .occurrences_of(&id("m1", "inconnu"), subnet::index::EntryKind::Track)
        .await
        .is_err());
    assert!(state
        .query
        .content_group(&id("m1", "inconnu"), subnet::index::EntryKind::Track)
        .await
        .unwrap()
        .is_none());
}

/// Occurrence représentative par MBID (C2/C3) et `resolve` par ID composé.
#[tokio::test]
async fn representative_for_mbid_et_resolve() {
    let (state, _a, _b) = hub_2_instances().await;
    state.scan_now().await.expect("scan initial");

    // MBID connu : l'occurrence représentative (m1, premier du manifeste).
    let rep = state
        .query
        .representative_for_mbid(&MusicBrainzId("mbid-song-1".into()))
        .await
        .unwrap()
        .expect("représentant présent");
    assert_eq!(rep.member, MemberId("m1".into()));
    assert_eq!(rep.local_id, LocalId("so-1".into()));
    // MBID inconnu : None.
    assert!(state
        .query
        .representative_for_mbid(&MusicBrainzId("mbid-inconnu".into()))
        .await
        .unwrap()
        .is_none());

    // resolve : l'occurrence exacte par son ID composé.
    let occ = state.query.resolve(&id("m1", "so-1")).await.unwrap();
    assert_eq!(occ.len(), 1);
    assert_eq!(occ[0].local_id, LocalId("so-1".into()));
}

/// `search3` : la limite `song_count` est respectée (un seul groupe renvoyé
/// quand `song_count = 1`), et un groupe dont **tous** les membres sont down
/// est sauté (dégradation propre, invariant §4) sans faire tomber la requête.
#[tokio::test]
async fn search3_limite_song_count_et_groupe_all_down_saute() {
    let (state, _stub_a, stub_b) = hub_2_instances().await;
    state.scan_now().await.expect("scan initial");
    // Contenu présent UNIQUEMENT sur m2.
    stub_b.add_album("al-9", "Album Neuf", "ar-9", 2024, 2);
    state.scan_now().await.expect("rescan");

    // song_count = 1 : un seul groupe renvoyé même s'il y en a plusieurs.
    let res = state.query.search3("", 10, 10, 1).await.unwrap();
    assert_eq!(res.songs.len(), 1, "limite song_count respectée");

    // m2 tombe (ping KO) : le groupe « Album Neuf » (uniquement sur m2) est
    // sauté ; le groupe « Love Song » (m1 up) passe encore.
    stub_b.fail_ping.store(true, Ordering::SeqCst);
    state.registry.refresh_health(&state.store).await;
    let res = state.query.search3("Titre al-9", 10, 10, 10).await.unwrap();
    assert!(res.songs.is_empty(), "groupe all-down sauté (m2 down)");
    let res = state.query.search3("Love", 10, 10, 10).await.unwrap();
    assert_eq!(res.songs.len(), 1, "groupe avec m1 up toujours servi");
    assert_eq!(res.songs[0].member, MemberId("m1".into()));
}

fn occurrence(
    kind: subnet::index::EntryKind,
    member: &str,
    local: &str,
    parent: Option<&str>,
    year: Option<i64>,
    mbid: Option<&str>,
) -> IndexEntry {
    IndexEntry {
        kind,
        mbid: mbid.map(|m| MusicBrainzId(m.into())),
        member: MemberId(member.into()),
        local_id: LocalId(local.into()),
        parent_local_id: parent.map(|p| LocalId(p.into())),
        title: "Dreamtime".into(),
        artist: "The Stranglers".into(),
        album: "Dreamtime".into(),
        year,
        match_status: MatchStatus::Heuristic,
        entry_key: String::new(),
        score: None,
        media: Default::default(),
    }
}

/// Doublon observé en production : un membre a MBID et année, l'autre ni
/// l'un ni l'autre. Un seul album, quel que soit le membre écrit en premier.
#[tokio::test]
async fn album_sans_mbid_ni_annee_fusionne_quel_que_soit_l_ordre_d_ecriture() {
    use subnet::index::EntryKind::Album;
    let rich = occurrence(Album, "m1", "a", None, Some(1986), Some("x"));
    let poor = occurrence(Album, "m2", "b", None, None, None);
    for order in [[&rich, &poor], [&poor, &rich]] {
        let (state, _a, _b) = hub_2_instances().await;
        for e in order {
            state.store.upsert(e, "scan").await.unwrap();
        }
        let occ = state
            .query
            .occurrences_of(&id("m2", "b"), subnet::index::EntryKind::Track)
            .await
            .unwrap();
        assert_eq!(occ.len(), 2);
    }
}

/// La source préférée d'un morceau est rangée sur un autre album : l'album
/// demandé garde tout de même son morceau, servi par l'autre membre.
#[tokio::test]
async fn morceau_dont_la_source_preferee_est_ailleurs_reste_dans_l_album() {
    use subnet::index::EntryKind::{Album, Track};
    let (state, _a, _b) = hub_2_instances().await;
    for e in [
        occurrence(Album, "m2", "al", None, None, None),
        occurrence(Track, "m2", "t2", Some("al"), None, None),
        occurrence(Track, "m1", "t1", Some("compil"), None, None),
    ] {
        state.store.upsert(&e, "scan").await.unwrap();
    }
    let (_, songs) = state
        .query
        .album_songs(&id("m2", "al"))
        .await
        .unwrap()
        .expect("album");
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0].local_id, LocalId("t2".into()));
}

/// Deux fichiers d'une même piste dans le même album (cas réel : « A Moon
/// Shaped Pool ») : une seule est servie et comptée. Une durée nettement
/// différente désigne une autre version, qui reste.
#[tokio::test]
async fn copies_d_une_piste_dans_un_album_masquees() {
    use subnet::index::EntryKind::{Album, Track};
    let (state, _a, _b) = hub_2_instances().await;
    let mut entries = vec![occurrence(Album, "m1", "al", None, None, None)];
    for (local, duration) in [("t1", 220), ("t2", 221), ("t3", 300)] {
        let mut e = occurrence(Track, "m1", local, Some("al"), None, None);
        e.media.track = Some(1);
        e.media.duration = Some(duration);
        entries.push(e);
    }
    state.store.upsert_batch(&entries, "scan").await.unwrap();

    let (_, songs) = state
        .query
        .album_songs(&id("m1", "al"))
        .await
        .unwrap()
        .expect("album");
    let served: Vec<&str> = songs.iter().map(|s| s.local_id.0.as_str()).collect();
    assert_eq!(served, ["t1", "t3"]);
    let album = state
        .store
        .find_by_composed(&id("m1", "al"))
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.kind == Album)
        .expect("album en base");
    let counts = state.query.track_counts([&album]).await.unwrap();
    assert_eq!(counts[&(MemberId("m1".into()), LocalId("al".into()))], 2);
}

/// Seuls les morceaux des albums demandés sont comptés (et donc lus).
#[tokio::test]
async fn les_comptes_ne_couvrent_que_les_albums_demandes() {
    use subnet::index::EntryKind::{Album, Track};
    let (state, _a, _b) = hub_2_instances().await;
    let entries = [
        occurrence(Album, "m1", "al-1", None, None, None),
        occurrence(Album, "m1", "al-2", None, None, None),
        occurrence(Track, "m1", "t1", Some("al-1"), None, None),
        occurrence(Track, "m1", "t2", Some("al-2"), None, None),
    ];
    state.store.upsert_batch(&entries, "scan").await.unwrap();

    let demande = state
        .store
        .find_by_composed(&id("m1", "al-1"))
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.kind == Album)
        .expect("album en base");
    let counts = state.query.track_counts([&demande]).await.unwrap();
    assert_eq!(counts.len(), 1, "{counts:?}");
    assert_eq!(counts[&(MemberId("m1".into()), LocalId("al-1".into()))], 1);
}

/// `track_counts` compte les morceaux de **tout le groupe** de l'album (les
/// occurrences sur les autres membres comprises), copies masquées — exactement
/// comme `album_songs` : la liste (`songCount`) et la page `getAlbum`
/// affichent le même nombre, même quand les copies de l'album n'ont pas le
/// même contenu partout.
#[tokio::test]
async fn track_counts_compte_l_union_du_groupe_comme_album_songs() {
    use subnet::index::EntryKind::{Album, Track};
    let (state, _a, _b) = hub_2_instances().await;
    let mut entries = vec![
        // Même album (même MBID) sur m1 et m2.
        occurrence(Album, "m1", "al", None, Some(2020), Some("mbid-al")),
        occurrence(Album, "m2", "al", None, Some(2020), Some("mbid-al")),
    ];
    // m1 a 2 morceaux, m2 en a 3 dont un en commun avec m1 (même MBID t1/t3).
    for (member, local, mbid) in [
        ("m1", "t1", "mbid-t1"),
        ("m1", "t2", "mbid-t2"),
        ("m2", "t3", "mbid-t1"),
        ("m2", "t4", "mbid-t4"),
    ] {
        let mut e = occurrence(Track, member, local, Some("al"), Some(2020), Some(mbid));
        e.title = format!("Song {local}");
        entries.push(e);
    }
    state.store.upsert_batch(&entries, "scan").await.unwrap();

    let album = state
        .store
        .find_by_composed(&id("m1", "al"))
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.kind == Album)
        .expect("album en base");
    let counts = state.query.track_counts([&album]).await.unwrap();
    let (_, songs) = state
        .query
        .album_songs(&id("m1", "al"))
        .await
        .unwrap()
        .expect("album");
    assert_eq!(songs.len(), 3, "union dédoublonnée : t1/t3 -> 1, + t2, t4");
    assert_eq!(
        counts[&(MemberId("m1".into()), LocalId("al".into()))],
        songs.len() as i64,
        "songCount de la liste == nombre de morceaux servis par getAlbum"
    );
}

/// `album_counts` compte les albums dédoublonnés du groupe de l'artiste sur
/// tout le cluster, comme `artist_albums` : `albumCount` de la liste ==
/// nombre d'albums servis par `getArtist`.
#[tokio::test]
async fn album_counts_compte_l_union_du_groupe_comme_artist_albums() {
    use subnet::index::EntryKind::{Album, Artist};
    let (state, _a, _b) = hub_2_instances().await;
    let entries = vec![
        // Même artiste (même MBID) sur m1 et m2.
        occurrence(Artist, "m1", "ar", None, None, Some("mbid-ar")),
        occurrence(Artist, "m2", "ar", None, None, Some("mbid-ar")),
        // al-1 présent sur les deux membres (même MBID) ; al-2 seul sur m1.
        occurrence(
            Album,
            "m1",
            "al-1",
            Some("ar"),
            Some(2020),
            Some("mbid-al1"),
        ),
        occurrence(
            Album,
            "m2",
            "al-1",
            Some("ar"),
            Some(2020),
            Some("mbid-al1"),
        ),
        occurrence(
            Album,
            "m1",
            "al-2",
            Some("ar"),
            Some(2021),
            Some("mbid-al2"),
        ),
    ];
    state.store.upsert_batch(&entries, "scan").await.unwrap();

    let artist = state
        .store
        .find_by_composed(&id("m1", "ar"))
        .await
        .unwrap()
        .into_iter()
        .find(|e| e.kind == Artist)
        .expect("artiste en base");
    let counts = state.query.album_counts([&artist]).await.unwrap();
    let (_, albums) = state
        .query
        .artist_albums(&id("m1", "ar"))
        .await
        .unwrap()
        .expect("artiste");
    assert_eq!(albums.len(), 2, "al-1 dédoublonné inter-membres + al-2");
    assert_eq!(
        counts[&(MemberId("m1".into()), LocalId("ar".into()))],
        albums.len() as i64,
        "albumCount de la liste == nombre d'albums servis par getArtist"
    );
}

/// Une application copie le catalogue par pages : chaque contenu sort une
/// fois, les copies inter-membres fusionnées, dans l'ordre des titres.
#[tokio::test]
async fn les_pages_de_recherche_couvrent_chaque_contenu_une_fois() {
    use subnet::index::EntryKind::Track;
    let (state, _a, _b) = hub_2_instances().await;
    let mut entries = Vec::new();
    for member in ["m1", "m2"] {
        for n in [3, 1, 5, 2, 4] {
            let mut e = occurrence(Track, member, &format!("t{n}"), None, None, None);
            e.title = format!("titre {n}");
            entries.push(e);
        }
    }
    state.store.upsert_batch(&entries, "scan").await.unwrap();

    let mut served = Vec::new();
    for offset in [0, 2, 4, 6] {
        let pages = [(0, 0), (0, 0), (offset, 2)];
        let page = state.query.search3_page("", pages).await.unwrap();
        served.extend(page.songs.into_iter().map(|s| s.composed_id().to_string()));
    }
    assert_eq!(served, ["m1.t1", "m1.t2", "m1.t3", "m1.t4", "m1.t5"]);
}

/// `fromYear`/`toYear` inclusifs ; un morceau sans année reste tiré.
#[tokio::test]
async fn le_tirage_filtre_les_annees_connues_seulement() {
    use subnet::index::EntryKind::Track;
    let (state, _a, _b) = hub_2_instances().await;
    let mut entries = Vec::new();
    for (local, year) in [
        ("avant", Some(1999)),
        ("debut", Some(2000)),
        ("fin", Some(2020)),
        ("apres", Some(2021)),
        ("inconnue", None),
    ] {
        let mut e = occurrence(Track, "m1", local, None, year, None);
        e.title = local.into();
        entries.push(e);
    }
    state.store.upsert_batch(&entries, "scan").await.unwrap();

    let songs = state
        .query
        .random_songs(10, Some(2000), Some(2020), 1)
        .await
        .unwrap();
    let mut served: Vec<&str> = songs.iter().map(|s| s.local_id.0.as_str()).collect();
    served.sort_unstable();
    assert_eq!(served, ["debut", "fin", "inconnue"]);
}

/// Les pages d'albums se suivent sans trou ni répétition, copies fusionnées,
/// ajouts les plus récents d'abord et date inconnue en dernier.
#[tokio::test]
async fn les_pages_d_albums_recents_se_suivent() {
    use subnet::client::models::AlbumListType::Newest;
    use subnet::index::EntryKind::Album;
    let (state, _a, _b) = hub_2_instances().await;
    let mut entries = Vec::new();
    for member in ["m1", "m2"] {
        for (local, created) in [
            ("vieux", Some("2001")),
            ("inconnu", None),
            ("neuf", Some("2020")),
        ] {
            let mut e = occurrence(Album, member, local, None, None, None);
            e.title = local.into();
            e.media.created = created.map(Into::into);
            entries.push(e);
        }
    }
    state.store.upsert_batch(&entries, "scan").await.unwrap();

    let mut served = Vec::new();
    for offset in [0, 2] {
        let page = state
            .query
            .album_list(Newest, None, None, 1, offset, 2)
            .await
            .unwrap();
        served.extend(page.into_iter().map(|a| a.composed_id().to_string()));
    }
    assert_eq!(served, ["m1.neuf", "m1.vieux", "m1.inconnu"]);
}

/// Album et piste de même titre et même année (« Creep ») : deux contenus.
/// L'album s'ouvre et la recherche renvoie les deux.
#[tokio::test]
async fn album_et_piste_homonymes_restent_deux_contenus() {
    use subnet::index::EntryKind::{Album, Track};
    let (state, _a, _b) = hub_2_instances().await;
    let entries = [
        occurrence(Track, "m1", "a-piste", Some("z-album"), None, None),
        occurrence(Album, "m1", "z-album", None, None, None),
    ];
    state.store.upsert_batch(&entries, "scan").await.unwrap();

    let (_, songs) = state
        .query
        .album_songs(&id("m1", "z-album"))
        .await
        .unwrap()
        .expect("album");
    assert_eq!(songs.len(), 1);
    let res = state.query.search3("Dreamtime", 10, 10, 10).await.unwrap();
    assert_eq!((res.albums.len(), res.songs.len()), (1, 1));
}

/// Un membre numérote albums et morceaux séparément : les deux entrées « 7 »
/// coexistent et chaque id est résolu selon ce qu'on en demande.
#[tokio::test]
async fn meme_id_local_pour_un_album_et_un_morceau() {
    use subnet::index::EntryKind::{Album, Track};
    let (state, _a, _b) = hub_2_instances().await;
    let entries = [
        occurrence(Album, "m1", "7", None, None, None),
        occurrence(Track, "m1", "7", Some("7"), None, None),
    ];
    state.store.upsert_batch(&entries, "scan").await.unwrap();

    assert_eq!(state.store.count().await.unwrap(), 2);
    let (_, songs) = state
        .query
        .album_songs(&id("m1", "7"))
        .await
        .unwrap()
        .expect("album");
    assert_eq!(songs.len(), 1);
}

/// `search3` paginé : les pages se suivent sans recouvrement jusqu'à la page
/// vide, sinon un client qui se synchronise ne s'arrête jamais.
#[tokio::test]
async fn search3_pagine_jusqu_a_la_page_vide() {
    let (state, _a, _b) = hub_2_instances().await;
    state.scan_now().await.expect("scan initial");

    let mut seen = std::collections::HashSet::new();
    let mut offset = 0;
    loop {
        let pages = [(0, 0), (0, 0), (offset, 2)];
        let res = state.query.search3_page("\"\"", pages).await.unwrap();
        if res.songs.is_empty() {
            break;
        }
        for song in res.songs {
            assert!(
                seen.insert(song.composed_id().to_string()),
                "morceau répété"
            );
        }
        offset += 2;
        assert!(offset < 100, "la pagination ne se termine pas");
    }
    assert_eq!(seen.len(), 5);
}
