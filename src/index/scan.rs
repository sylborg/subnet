//! Scans périodiques des membres (alimentation de l'index global) — **scan
//! incrémental avec reprise sur checkpoint** (issue #9 / C1, ADR 0002 option 2).
//!
//! Parcours **noyau Subsonic 1.13+ uniquement**, paginé et borné :
//! `getAlbumList2` (pages de [`PAGE_SIZE`]) → `getAlbum` par album, avec une
//! concurrence bornée ([`ALBUM_CONCURRENCY`]) pour tenir le critère de perf
//! « scan < 15 min pour ~10k titres » (issue #29). Chaque appel est réessayé
//! sur erreur transitoire (HTTP 5xx/504, timeout réseau) : un NAS derrière un
//! reverse proxy ou en plein rescan de sa bibliothèque peut répondre 504.
//!
//! Mécanique (ADR 0002) :
//! - **un seul scan à la fois par membre** (verrou [`Scanner::lock_for`]) :
//!   couvre le scan périodique, le rescan `/notify` et le scan manuel ;
//! - chaque scan a un `scan_id` neuf, persisté dans `member_scans` avec son
//!   statut (`running`/`complete`/`failed`) et son **checkpoint** (`offset` de
//!   la prochaine page `getAlbumList2`) ;
//! - les entrées upsertées portent le `scan_id` courant ; à la **fin d'un scan
//!   complet**, dans une même transaction : purge des entrées du membre non
//!   revues (`scan_id <> courant`, = suppressions côté membre) + marquage
//!   `complete`. **Un scan interrompu ou en échec ne purge jamais rien** :
//!   l'index reste un cache périmé mais cohérent (invariant §5) ;
//! - **reprise** : si le dernier scan est resté `running` (processus arrêté
//!   en cours de scan), le prochain reprend **avec le même `scan_id`** depuis
//!   le checkpoint `offset` — le checkpoint n'est persisté qu'après que la
//!   page a été entièrement écrite avec ce `scan_id`, donc rien n'est perdu
//!   ni purgé à tort ;
//! - pas de `DELETE` upfront : contrairement à un rescan « delete + reinsert »,
//!   un scan incrémental ne vide pas l'index du membre en début de parcours.
//!
//! Réconciliation par `musicBrainzId` quand présent ; sinon **fallback
//! heuristique** (titre/artiste/année normalisés) avec score et statut
//! « match faible » sous le seuil — calculés à l'écriture par le store
//! (issue #10 / C2, module [`crate::index::reconcile`]) : le scan ne fait que
//! poser les métadonnées brutes, `upsert_batch` calcule `entry_key`/`score`/
//! `match_status`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::client::models::AlbumListType;
use crate::client::ClientError;
use crate::domain::{LocalId, MemberId, MusicBrainzId};
use crate::error::Result;
use crate::index::model::{EntryKind, IndexEntry, MatchStatus, MediaInfo, ScanStatus};
use crate::registry::member::Member;
use crate::registry::Registry;

use super::store::IndexStore;

/// Taille des pages de `getAlbumList2`.
const PAGE_SIZE: u32 = 500;
/// Nombre max de `getAlbum` concurrents.
const ALBUM_CONCURRENCY: usize = 8;
/// Attentes entre tentatives sur erreur transitoire (504/5xx/timeout) :
/// 3 tentatives au total.
const RETRY_BACKOFF: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(5)];

pub struct Scanner {
    store: IndexStore,
    /// Verrou par membre : un seul scan à la fois par membre (ADR 0002),
    /// partagé entre scan périodique, `/notify` et scan manuel. Le
    /// `Mutex` std ne tient que pour insérer/retirer la clé (pas d'await
    /// dedans) ; le vrai verrou est le `tokio::sync::Mutex` par membre.
    locks: Mutex<HashMap<MemberId, Arc<tokio::sync::Mutex<()>>>>,
    /// Attentes entre tentatives ([`RETRY_BACKOFF`]) ; injectable en test.
    backoff: [Duration; 2],
}

/// Nouvel identifiant de génération de scan (16 octets aléatoires, hex).
fn new_scan_id() -> String {
    use rand_core::{OsRng, RngCore};
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

/// Erreur transitoire : on réessaie (504 d'un reverse proxy, 5xx, timeout).
fn is_transient(e: &ClientError) -> bool {
    match e {
        ClientError::Http(_) => true,
        ClientError::HttpStatus(s) => s.is_server_error(),
        _ => false,
    }
}

/// Appelle `f` sur erreur transitoire avec une attente de `backoff[i]` avant
/// chaque nouvel essai (`backoff.len() + 1` tentatives). Travaille sur `ClientError` (appels
/// client) ; le `?` au site d'appel convertit en [`Error`].
async fn with_retry<T, F, Fut>(
    what: &str,
    backoff: [Duration; 2],
    mut f: F,
) -> std::result::Result<T, ClientError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, ClientError>>,
{
    let mut waits = backoff.iter();
    loop {
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) if is_transient(&e) => match waits.next() {
                Some(wait) => {
                    tracing::warn!(what, error = %e, "erreur transitoire, nouvel essai dans {wait:?}");
                    tokio::time::sleep(*wait).await;
                }
                None => return Err(e),
            },
            Err(e) => return Err(e),
        }
    }
}

impl Scanner {
    pub fn new(store: IndexStore) -> Self {
        Self {
            store,
            locks: Mutex::new(HashMap::new()),
            backoff: RETRY_BACKOFF,
        }
    }

    /// Verrou d'un membre : un seul scan à la fois par membre (ADR 0002),
    /// partagé entre toutes les sources de déclenchement.
    fn lock_for(&self, member: &MemberId) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.locks.lock().expect("locks mutex poisoned");
        locks.entry(member.clone()).or_default().clone()
    }

    /// Scanne un membre via l'API (noyau 1.13+ uniquement) et alimente
    /// l'index global — **scan incrémental** (issue #9) :
    ///
    /// - si le dernier scan du membre est resté `running` (interrompu), il est
    ///   **repris** avec le même `scan_id` depuis le checkpoint `offset` ;
    /// - sinon un nouveau `scan_id` est démarré depuis `offset = 0` : les
    ///   entrées existantes sont upsertées (mises à jour), jamais supprimées
    ///   en début de scan ;
    /// - en fin de scan complet, purge transactionnelle des entrées non revues
    ///   (suppressions côté membre) + marquage `complete` ;
    /// - en cas d'échec définitif, marquage `failed` et **aucune purge**.
    ///
    /// Retourne le nombre d'entrées indexées (artistes + albums + morceaux,
    /// issue #14 / D2 — écrites avec ce scan). Une erreur sur un album
    /// dégrade localement (on saute l'album) sans faire tomber le scan.
    pub async fn scan_member(&self, member: &Member) -> Result<usize> {
        let lock = self.lock_for(&member.id);
        let _guard = lock.lock().await;
        // **Métrique index** (issue #22 / F1) : durée + entrées du scan.
        let started = std::time::Instant::now();
        tracing::info!(member = %member.id, "scan du membre démarré");
        let client = member.client();

        // 1. Reprise sur checkpoint : un scan resté `running` (interrompu)
        //    reprend avec le même scan_id, depuis le dernier offset persisté.
        let previous = self.store.get_scan(&member.id).await?;
        let reprise = matches!(&previous, Some(s) if s.status == ScanStatus::Running);
        let (scan_id, mut offset, mut total) = match previous {
            Some(s) if s.status == ScanStatus::Running => {
                tracing::info!(
                    member = %member.id,
                    scan_id = %s.scan_id,
                    offset = s.offset,
                    entries = s.entries,
                    "reprise du scan interrompu sur checkpoint"
                );
                (s.scan_id, s.offset.max(0) as u32, s.entries.max(0) as usize)
            }
            Some(s) => {
                tracing::info!(
                    member = %member.id,
                    ancien_scan_id = %s.scan_id,
                    ancien_statut = ?s.status,
                    "nouveau scan incrémental (upsert, purge par génération en fin de scan)"
                );
                (new_scan_id(), 0, 0)
            }
            None => (new_scan_id(), 0, 0),
        };
        self.store.start_scan(&member.id, &scan_id).await?;

        let result = self
            .run_scan(member, &client, &scan_id, &mut offset, &mut total, reprise)
            .await;
        match result {
            Ok(()) => {
                let purged = self
                    .store
                    .complete_scan_tx(&member.id, &scan_id, total as i64)
                    .await?;
                tracing::info!(metric = "index.scan", member = %member.id, scan_id = %scan_id, entries = total, purged, duration_ms = started.elapsed().as_millis() as u64, "scan du membre terminé (purge par génération des entrées non revues)");
                Ok(total)
            }
            Err(e) => {
                // Échec définitif : statut `failed`, AUCUNE purge — l'index
                // reste un cache périmé mais cohérent (invariant §5, ADR 0002).
                if let Err(e2) = self.store.mark_scan_failed(&member.id, &scan_id).await {
                    tracing::warn!(member = %member.id, error = %e2, "marquage failed du scan en échec");
                }
                Err(e)
            }
        }
    }

    /// Boucle paginée du scan : `getAlbumList2` page par page depuis `offset`,
    /// `getAlbum` par album (concurrence bornée), upsert du lot de la page
    /// avec le `scan_id` courant, puis checkpoint. Le checkpoint n'avance
    /// qu'après écriture complète de la page : à la reprise, tout ce qui est
    /// `< offset` a été écrit avec ce `scan_id`.
    async fn run_scan(
        &self,
        member: &Member,
        client: &crate::client::OpenSubsonicClient,
        scan_id: &str,
        offset: &mut u32,
        total: &mut usize,
        reprise: bool,
    ) -> Result<()> {
        // 0. Artistes (`getArtists`, noyau 1.13+) : indexés comme entrées
        //    `kind=artist` (issue #14 / D2) — fatale comme une page : la purge
        //    par génération ne doit jamais vider les artistes sur un échec
        //    transitoire.
        let artists = with_retry("getArtists", self.backoff, || client.get_artists()).await?;
        let artist_entries: Vec<IndexEntry> = artists
            .index
            .into_iter()
            .flat_map(|group| group.artist)
            .map(|a| IndexEntry {
                kind: EntryKind::Artist,
                mbid: a.music_brainz_id.clone().map(MusicBrainzId),
                member: member.id.clone(),
                local_id: LocalId(a.id.clone()),
                parent_local_id: None,
                title: a.name.clone(),
                artist: a.name,
                album: String::new(),
                year: None,
                match_status: MatchStatus::Heuristic,
                entry_key: String::new(),
                score: None,
                media: MediaInfo {
                    cover_art: a.cover_art,
                    ..Default::default()
                },
            })
            .collect();
        // À la reprise, les artistes sont déjà comptés dans `entries` du
        // checkpoint (mêmes entrées, upsertées) : on ne les re-comptabilise pas.
        if !reprise {
            *total += artist_entries.len();
        }
        self.store.upsert_batch(&artist_entries, scan_id).await?;
        // Checkpoint aussi après les artistes : une interruption juste après
        // ne doit pas perdre leur comptabilisation dans `member_scans.entries`.
        self.store
            .update_scan_checkpoint(&member.id, scan_id, *offset as i64, *total as i64)
            .await?;

        loop {
            // Erreur fatale sur une page (après retries) : le scan s'arrête,
            // statut `failed`, aucune purge (voir scan_member).
            let page = with_retry("getAlbumList2", self.backoff, || {
                client.get_album_list2(AlbumListType::AlphabeticalByName, PAGE_SIZE, *offset)
            })
            .await?;
            let n = page.albums.len() as u32;
            tracing::debug!(member = %member.id, offset = *offset, n, "page d'albums");
            if n == 0 {
                break;
            }

            // 2. `getAlbum` par album, concurrence bornée ; collecte des entrées
            //    (pas d'écriture dans les tâches : le lot de la page est écrit
            //    en une transaction, AVANT le checkpoint).
            let entries = self.fetch_albums(member, client, &page.albums).await;
            let written = entries.len();
            self.store.upsert_batch(&entries, scan_id).await?;
            *total += written;

            // 3. Checkpoint persisté après l'écriture de la page.
            *offset += n;
            self.store
                .update_scan_checkpoint(&member.id, scan_id, *offset as i64, *total as i64)
                .await?;

            if n < PAGE_SIZE {
                break;
            }
        }
        Ok(())
    }

    /// Entrées de la page : chaque album (`kind=album`, parent = artiste) +
    /// `getAlbum` pour chaque album de la page, concurrence bornée
    /// ([`ALBUM_CONCURRENCY`]) pour les morceaux (`kind=track`, parent =
    /// album). Un album en échec définitif est sauté (dégradation locale,
    /// tracé) : ses entrées gardent l'ancien `scan_id` et seront purgées en
    /// fin de scan — c'est le comportement voulu (l'album n'a pas été revu
    /// par ce scan).
    async fn fetch_albums(
        &self,
        member: &Member,
        client: &crate::client::OpenSubsonicClient,
        albums: &[crate::client::models::Album],
    ) -> Vec<IndexEntry> {
        let sem = Arc::new(Semaphore::new(ALBUM_CONCURRENCY));
        let mut set: JoinSet<std::result::Result<Vec<IndexEntry>, ClientError>> = JoinSet::new();
        for album in albums {
            let client = client.clone();
            let member_id = member.id.clone();
            let sem = sem.clone();
            let album = album.clone();
            let backoff = self.backoff;
            set.spawn(async move {
                let _permit = sem.acquire_owned().await.expect("semaphore");
                let detail =
                    with_retry("getAlbum", backoff, || client.get_album(&album.id)).await?;
                let mut entries = Vec::with_capacity(detail.song.len() + 1);
                // L'album lui-même (issue #14 / D2) : parent = artiste local.
                entries.push(IndexEntry {
                    kind: EntryKind::Album,
                    mbid: album.music_brainz_id.clone().map(MusicBrainzId),
                    member: member_id.clone(),
                    local_id: LocalId(album.id.clone()),
                    parent_local_id: album.artist_id.clone().map(LocalId),
                    title: album.name.clone(),
                    artist: album.artist.clone().unwrap_or_default(),
                    album: album.name.clone(),
                    year: album.year,
                    match_status: MatchStatus::Heuristic,
                    entry_key: String::new(),
                    score: None,
                    media: MediaInfo {
                        duration: album.duration,
                        created: album.created.clone(),
                        cover_art: album.cover_art.clone(),
                        ..Default::default()
                    },
                });
                for song in &detail.song {
                    let mbid = song.music_brainz_id.clone().map(MusicBrainzId);
                    // Hint ; `entry_key`/`score`/`match_status` définitifs sont
                    // recalculés à l'upsert par réconciliation (issue #10 / C2) :
                    // `exact_mbid` si MBID, sinon fallback heuristique tracé.
                    let match_status = if mbid.is_some() {
                        MatchStatus::ExactMbid
                    } else {
                        MatchStatus::Heuristic
                    };
                    entries.push(IndexEntry {
                        kind: EntryKind::Track,
                        mbid,
                        member: member_id.clone(),
                        local_id: LocalId(song.id.clone()),
                        // L'album interrogé, et non `parent` : celui-ci désigne le
                        // dossier du fichier sur les serveurs à arborescence.
                        parent_local_id: Some(LocalId(album.id.clone())),
                        title: song.title.clone(),
                        artist: song
                            .artist
                            .clone()
                            .unwrap_or_else(|| detail.album.artist.clone().unwrap_or_default()),
                        album: song
                            .album
                            .clone()
                            .unwrap_or_else(|| detail.album.name.clone()),
                        year: song.year.or(detail.album.year),
                        match_status,
                        entry_key: String::new(),
                        score: None,
                        media: MediaInfo {
                            track: song.track,
                            disc: song.disc_number,
                            duration: song.duration,
                            created: None,
                            cover_art: song.cover_art.clone(),
                        },
                    });
                }
                Ok(entries)
            });
        }
        let mut out = Vec::new();
        while let Some(res) = set.join_next().await {
            match res {
                Ok(Ok(entries)) => out.extend(entries),
                Ok(Err(e)) => {
                    tracing::warn!(member = %member.id, error = %e, "album sauté après échec définitif");
                }
                Err(e) => {
                    tracing::warn!(member = %member.id, error = %e, "tâche de scan interrompue");
                }
            }
        }
        out
    }

    /// Un membre retiré pendant son scan a réécrit des entrées : les purger
    /// (invariant §5, pas d'orphelines).
    pub async fn forget_if_removed(&self, registry: &Registry, id: &MemberId) -> Result<()> {
        if registry.get(id).await.is_none() {
            self.store.delete_member(id).await?;
        }
        Ok(())
    }

    /// Scanne tous les membres **sains** du cluster, dans l'**ordre du
    /// manifeste** (déterministe — `Registry::members()` itère une `HashMap`,
    /// et l'ordre de scan inter-membres a un effet observable : le score de
    /// réconciliation heuristique de la première occurrence vue, issue #10).
    /// Un membre dégradé (`ping` KO) est sauté : aucune requête ne lui est
    /// adressée, les requêtes du Hub dégradent proprement (invariant §4).
    pub async fn scan_all(&self, registry: &Registry) -> Result<()> {
        let mut members = registry.members().await;
        let order = registry.manifest_order();
        members.sort_by_key(|m| order.iter().position(|x| x == &m.id).unwrap_or(usize::MAX));
        for member in members {
            // État relu : l'administrateur a pu agir depuis le début du tour.
            let Some(member) = registry.get(&member.id).await else {
                continue;
            };
            if member.disabled {
                continue;
            }
            if !member.is_available() {
                tracing::warn!(member = %member.id, "scan sauté : membre dégradé (ping KO)");
                continue;
            }
            if let Err(e) = self.scan_member(&member).await {
                tracing::warn!(member = %member.id, error = %e, "scan du membre en échec");
            }
            self.forget_if_removed(registry, &member.id).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::model::EntryKind;
    use crate::index::store::IndexStore;
    use crate::registry::manifest::{Credential, ManifestMember};
    use crate::registry::member::Transport;
    use std::net::SocketAddr;
    use std::sync::atomic::Ordering;
    use subnet_stub;

    const STUB_PASSWORD: &str = "stub-password";

    async fn memory_store() -> IndexStore {
        let store = IndexStore::connect_memory().await.expect("store mémoire");
        store.migrate().await.expect("migrations");
        store
    }

    fn member(id: &str, url: &str) -> Member {
        let def = ManifestMember {
            id: id.to_string(),
            url: url.to_string(),
            transport: Transport::Direct,
            service_user: "subnet".to_string(),
            contact: None,
            credential: crate::registry::manifest::CredentialRef::Password {
                env: "INUTILE".into(),
            },
            notify: None,
        };
        Member::from_manifest(
            &def,
            &Credential::Password(STUB_PASSWORD.to_string()),
            Duration::from_secs(5),
        )
    }

    async fn spawn_stub(catalog_albums: usize) -> (String, Arc<subnet_stub::StubState>) {
        subnet_stub::spawn_with_catalog(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            STUB_PASSWORD,
            false,
            catalog_albums,
        )
        .await
    }

    /// Scan initial complet sur le catalogue en dur du stub (2 albums,
    /// 5 morceaux) : entrées indexées, scan marqué `complete`.
    #[tokio::test]
    async fn scan_initial_complet_et_statut_complete() {
        let (url, _stub) = spawn_stub(0).await;
        let store = memory_store().await;
        let scanner = Scanner::new(store.clone());
        let m = member("nas", &url);

        let n = scanner.scan_member(&m).await.expect("scan OK");
        // 5 morceaux + 2 albums + 2 artistes (issue #14 / D2).
        assert_eq!(n, 9);
        assert_eq!(store.count().await.unwrap(), 9);
        assert_eq!(store.count_member(&m.id).await.unwrap(), 9);
        assert_eq!(store.count_kind(&m.id, EntryKind::Track).await.unwrap(), 5);
        assert_eq!(store.count_kind(&m.id, EntryKind::Album).await.unwrap(), 2);
        assert_eq!(store.count_kind(&m.id, EntryKind::Artist).await.unwrap(), 2);

        let scan = store.get_scan(&m.id).await.unwrap().expect("scan présent");
        assert_eq!(scan.status, ScanStatus::Complete);
        assert!(scan.finished_at.is_some());
        assert_eq!(scan.entries, 9);
        // Toutes les entrées portent le scan_id du scan terminé.
        assert_eq!(store.count_by_scan(&m.id, &scan.scan_id).await.unwrap(), 9);
    }

    /// `parent` désigne un dossier sur certains serveurs : les morceaux sont
    /// tout de même rangés sous leur album.
    #[tokio::test]
    async fn morceaux_ranges_sous_leur_album_meme_si_parent_est_un_dossier() {
        let (url, stub) = spawn_stub(0).await;
        stub.folder_parents.store(true, Ordering::SeqCst);
        let store = memory_store().await;
        let m = member("nas", &url);

        Scanner::new(store.clone()).scan_member(&m).await.unwrap();

        let songs = store
            .find_children_of(&m.id, &[LocalId("al-1".into())], EntryKind::Track)
            .await
            .unwrap();
        assert_eq!(songs.len(), 3);
    }

    /// Rescan sans changement côté membre : scan incrémental (nouveau scan_id),
    /// upsert sans delete upfront, aucune entrée perdue, statut complete.
    #[tokio::test]
    async fn rescan_sans_changement_ne_perd_rien() {
        let (url, _stub) = spawn_stub(0).await;
        let store = memory_store().await;
        let scanner = Scanner::new(store.clone());
        let m = member("nas", &url);

        scanner.scan_member(&m).await.unwrap();
        let scan1 = store.get_scan(&m.id).await.unwrap().unwrap();

        let n = scanner.scan_member(&m).await.expect("rescan OK");
        assert_eq!(n, 9);
        assert_eq!(
            store.count().await.unwrap(),
            9,
            "pas de doublon ni de perte"
        );
        let scan2 = store.get_scan(&m.id).await.unwrap().unwrap();
        assert_eq!(scan2.status, ScanStatus::Complete);
        assert_ne!(scan1.scan_id, scan2.scan_id, "nouvelle génération de scan");
        assert_eq!(store.count_by_scan(&m.id, &scan2.scan_id).await.unwrap(), 9);
    }

    /// Purge par génération : un album supprimé côté membre disparaît de
    /// l'index après rescan (ses entrées avaient l'ancien scan_id).
    #[tokio::test]
    async fn album_supprime_cote_membre_est_purge_apres_rescan() {
        let (url, stub) = spawn_stub(0).await;
        let store = memory_store().await;
        let scanner = Scanner::new(store.clone());
        let m = member("nas", &url);

        scanner.scan_member(&m).await.unwrap();
        assert_eq!(store.count_member(&m.id).await.unwrap(), 9);

        // Suppression d'un album (2 morceaux) côté membre.
        stub.remove_album("al-2");
        let n = scanner.scan_member(&m).await.expect("rescan OK");
        assert_eq!(n, 6, "3 morceaux + 1 album + 2 artistes vus");
        assert_eq!(
            store.count_kind(&m.id, EntryKind::Track).await.unwrap(),
            3,
            "les 2 morceaux de l'album supprimé sont purgés (scan_id <> courant)"
        );
        assert_eq!(
            store.count_kind(&m.id, EntryKind::Album).await.unwrap(),
            1,
            "l'album supprimé est purgé aussi"
        );
        assert_eq!(store.count_member(&m.id).await.unwrap(), 6);
        let scan = store.get_scan(&m.id).await.unwrap().unwrap();
        assert_eq!(scan.status, ScanStatus::Complete);
    }

    /// Ajout d'un album côté membre : le rescan incrémental l'indexe.
    #[tokio::test]
    async fn album_ajoute_cote_membre_est_indexe_apres_rescan() {
        let (url, stub) = spawn_stub(0).await;
        let store = memory_store().await;
        let scanner = Scanner::new(store.clone());
        let m = member("nas", &url);

        scanner.scan_member(&m).await.unwrap();
        assert_eq!(store.count_member(&m.id).await.unwrap(), 9);

        stub.add_album("al-3", "Album Trois", "ar-1", 2022, 2);
        scanner.scan_member(&m).await.expect("rescan OK");
        assert_eq!(
            store.count_kind(&m.id, EntryKind::Track).await.unwrap(),
            7,
            "les 2 morceaux du nouvel album sont indexés"
        );
        assert_eq!(store.count_member(&m.id).await.unwrap(), 12);
    }

    /// Robustesse du scan (issue #29, NAS réel) : un 504 transitoire (reverse
    /// proxy qui coupe à 60 s, NAS en plein rescan) est réessayé, le scan
    /// réussit. Backoff à zéro : le test ne dort pas.
    #[tokio::test]
    async fn scan_reessaie_sur_504_transitoire() {
        let (url, stub) = spawn_stub(0).await;
        let store = memory_store().await;
        let scanner = Scanner {
            backoff: [Duration::ZERO; 2],
            ..Scanner::new(store.clone())
        };
        // Les 2 premiers appels du scan prennent un 504 ; le 3e passe.
        stub.fail_first_n.store(2, Ordering::SeqCst);
        let n = scanner
            .scan_member(&member("nas", &url))
            .await
            .expect("scan OK malgré les 504 transitoires");
        assert_eq!(n, 9, "le retry a permis de terminer le scan");
    }

    /// Scan en échec définitif (page `getAlbumList2` en 500 persistant) :
    /// statut `failed`, **aucune purge** — l'index garde les entrées du scan
    /// précédent (cache périmé mais cohérent, invariant §5). Le rescan suivant
    /// repart à zéro (nouveau scan_id) et réussit.
    #[tokio::test]
    async fn scan_en_echec_ne_purge_pas_et_rescan_repart_proprement() {
        let (url, stub) = spawn_stub(0).await;
        let store = memory_store().await;
        let scanner = Scanner {
            backoff: [Duration::ZERO; 2],
            ..Scanner::new(store.clone())
        };
        let m = member("nas", &url);

        scanner.scan_member(&m).await.unwrap();
        assert_eq!(store.count().await.unwrap(), 9);
        let scan_ok = store.get_scan(&m.id).await.unwrap().unwrap();

        // Les 3 prochaines requêtes (les 3 tentatives de la page 0) en 504/500.
        stub.fail_first_n.store(3, Ordering::SeqCst);
        let err = scanner
            .scan_member(&m)
            .await
            .expect_err("scan en échec définitif");
        assert!(
            err.to_string().contains("HTTP 504") || err.to_string().contains("HTTP 500"),
            "{err}"
        );

        let scan = store.get_scan(&m.id).await.unwrap().unwrap();
        assert_eq!(scan.status, ScanStatus::Failed);
        assert_ne!(
            scan.scan_id, scan_ok.scan_id,
            "le scan en échec a sa propre génération (nouveau scan_id)"
        );
        assert_eq!(
            store.count().await.unwrap(),
            9,
            "aucune purge sur scan en échec : l'index est conservé"
        );

        // Reprise : le membre répond à nouveau, le scan repart (failed →
        // nouveau scan_id depuis 0) et termine.
        let n = scanner.scan_member(&m).await.expect("rescan OK");
        assert_eq!(n, 9);
        let scan = store.get_scan(&m.id).await.unwrap().unwrap();
        assert_eq!(scan.status, ScanStatus::Complete);
        assert_ne!(scan.scan_id, scan_ok.scan_id);
        assert_eq!(store.count().await.unwrap(), 9);
    }

    /// Reprise sur checkpoint : un scan interrompu (tâche abortée) laisse un
    /// statut `running` + offset persisté ; le prochain scan reprend avec le
    /// **même scan_id** depuis cet offset (vérifié via les offsets demandés
    /// à `getAlbumList2`) et termine `complete`.
    #[tokio::test]
    async fn scan_interrompu_repris_sur_checkpoint_avec_meme_scan_id() {
        // 600 albums générés = 2 pages (500 + 100) côté getAlbumList2.
        let (url, stub) = spawn_stub(600).await;
        let store = memory_store().await;
        let scanner = Arc::new(Scanner::new(store.clone()));
        let m = member("nas", &url);

        // La page d'offset 500 ne répond pas (membre qui coupe) : le scan
        // bloque dessus après avoir persisté le checkpoint offset=500.
        stub.hang_album_list2_from_offset
            .store(500, Ordering::SeqCst);

        let scanner2 = scanner.clone();
        let m2 = m.clone();
        let handle = tokio::spawn(async move { scanner2.scan_member(&m2).await });

        // Attendre que le checkpoint offset=500 soit persisté (page 0 écrite).
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(s) = store.get_scan(&m.id).await.unwrap() {
                if s.status == ScanStatus::Running && s.offset >= 500 {
                    break;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "checkpoint jamais atteint"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let scan_interrompu = store.get_scan(&m.id).await.unwrap().unwrap();
        assert_eq!(scan_interrompu.status, ScanStatus::Running);
        assert_eq!(scan_interrompu.offset, 500);
        assert_eq!(
            scan_interrompu.entries, 5502,
            "2 artistes (stub en dur) + page 0 (500 albums x 10 morceaux + 500 albums) écrits"
        );

        // Interruption brutale du scan (processus tué = tâche abortée).
        handle.abort();
        let _ = handle.await;

        // Le membre répond à nouveau : reprise.
        stub.hang_album_list2_from_offset
            .store(u32::MAX, Ordering::SeqCst);
        let n = scanner.scan_member(&m).await.expect("reprise OK");
        assert_eq!(
            n, 6602,
            "6000 morceaux + 600 albums + 2 artistes (stub en dur) au total"
        );
        assert_eq!(store.count_member(&m.id).await.unwrap(), 6602);

        let scan = store.get_scan(&m.id).await.unwrap().unwrap();
        assert_eq!(scan.status, ScanStatus::Complete);
        assert_eq!(
            scan.scan_id, scan_interrompu.scan_id,
            "reprise avec le MÊME scan_id (les entrées déjà écrites sont conservées)"
        );
        // La reprise a bien demandé la page d'offset 500 (et pas 0).
        let offsets = stub.album_list2_offsets();
        assert!(
            offsets.contains(&500) && !offsets[offsets.len() - 2..].contains(&0),
            "reprise depuis l'offset du checkpoint, offsets vus : {offsets:?}"
        );
        assert_eq!(
            store.count_by_scan(&m.id, &scan.scan_id).await.unwrap(),
            6602
        );
    }

    /// Un seul scan à la fois par membre : pendant qu'un scan est bloqué
    /// (membre qui ne répond plus), un second déclenchement attend le verrou
    /// et ne fait aucun appel au membre.
    #[tokio::test]
    async fn pas_de_scans_concurrents_par_membre() {
        let (url, stub) = spawn_stub(0).await;
        let store = memory_store().await;
        let scanner = Arc::new(Scanner::new(store.clone()));
        let m = member("nas", &url);

        // Toute page getAlbumList2 bloque (membre down lent).
        stub.hang_album_list2_from_offset.store(0, Ordering::SeqCst);

        let scanner2 = scanner.clone();
        let m2 = m.clone();
        let first = tokio::spawn(async move { scanner2.scan_member(&m2).await });
        // Laisser le premier scan démarrer et bloquer sur la page 0.
        tokio::time::sleep(Duration::from_millis(300)).await;

        let scanner3 = scanner.clone();
        let m3 = m.clone();
        let second = tokio::spawn(async move { scanner3.scan_member(&m3).await });
        // Laisser le second tenter de démarrer.
        tokio::time::sleep(Duration::from_millis(300)).await;

        // Aucun appel concurrent de getAlbumList2 : le second scan attend le
        // verrou du membre (les retries du premier restent séquentiels).
        assert_eq!(
            stub.album_list2_max_in_flight(),
            1,
            "le second scan attend le verrou, aucune requête concurrente partie"
        );

        // Le membre revient : on interrompt le premier scan, le second prend
        // le relais (reprise sur le checkpoint du premier, même scan_id).
        stub.hang_album_list2_from_offset
            .store(u32::MAX, Ordering::SeqCst);
        first.abort();
        let _ = first.await;
        let n = second.await.expect("tâche second").expect("second scan OK");
        assert_eq!(n, 9);
        let scan = store.get_scan(&m.id).await.unwrap().unwrap();
        assert_eq!(scan.status, ScanStatus::Complete);
        assert_eq!(store.count().await.unwrap(), 9);
    }
}
