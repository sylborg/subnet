//! Scans périodiques des membres (alimentation de l'index global).
//!
//! Parcours **noyau Subsonic 1.13+ uniquement**, paginé et borné :
//! `getAlbumList2` (pages de [`PAGE_SIZE`]) → `getAlbum` par album, avec une
//! concurrence bornée ([`ALBUM_CONCURRENCY`]) pour tenir le critère de perf
//! « scan < 15 min pour ~10k titres » (issue #29). Chaque appel est réessayé
//! sur erreur transitoire (HTTP 5xx/504, timeout réseau) : un NAS derrière un
//! reverse proxy ou en plein rescan de sa bibliothèque peut répondre 504.
//!
//! Réconciliation par `musicBrainzId` quand présent ; sinon **fallback
//! heuristique** (titre/artiste/année), entrée tracée `MatchStatus::Heuristic`
//! = mode dégradé (invariant §5) — chemin nominal pour un membre Subsonic pur
//! sans MBID.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::client::models::AlbumListType;
use crate::client::ClientError;
use crate::domain::{LocalId, MusicBrainzId};
use crate::error::Result;
use crate::index::model::{IndexEntry, MatchStatus};
use crate::registry::member::Member;
use crate::registry::Registry;

use super::store::IndexStore;

/// Taille des pages de `getAlbumList2`.
const PAGE_SIZE: u32 = 500;
/// Nombre max de `getAlbum` concurrents.
const ALBUM_CONCURRENCY: usize = 8;
/// Nombre de tentatives sur erreur transitoire (504/5xx/timeout).
const MAX_ATTEMPTS: usize = 3;

pub struct Scanner {
    store: IndexStore,
}

/// Erreur transitoire : on réessaie (504 d'un reverse proxy, 5xx, timeout).
fn is_transient(e: &ClientError) -> bool {
    match e {
        ClientError::Http(_) => true,
        ClientError::HttpStatus(s) => s.is_server_error(),
        _ => false,
    }
}

/// Appelle `f` jusqu'à [`MAX_ATTEMPTS`] fois sur erreur transitoire,
/// avec un backoff court (2 s, 5 s). Travaille sur `ClientError` (appels
/// client) ; le `?` au site d'appel convertit en [`Error`].
async fn with_retry<T, F, Fut>(what: &str, mut f: F) -> std::result::Result<T, ClientError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, ClientError>>,
{
    let mut attempt = 0;
    loop {
        attempt += 1;
        match f().await {
            Ok(v) => return Ok(v),
            Err(e) if attempt < MAX_ATTEMPTS && is_transient(&e) => {
                let backoff = if attempt == 1 { 2 } else { 5 };
                tracing::warn!(what, attempt, error = %e, "erreur transitoire, nouvel essai dans {backoff}s");
                tokio::time::sleep(Duration::from_secs(backoff)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

impl Scanner {
    pub fn new(store: IndexStore) -> Self {
        Self { store }
    }

    /// Scanne un membre via l'API (noyau 1.13+ uniquement) et alimente
    /// l'index global. Rescan complet : les entrées du membre sont d'abord
    /// supprimées (l'index est un cache, invariant §5). Retourne le nombre
    /// de morceaux indexés. Une erreur sur un album dégrade localement
    /// (on saute l'album) sans faire tomber le scan.
    pub async fn scan_member(&self, member: &Member) -> Result<usize> {
        tracing::info!(member = %member.id, "scan du membre démarré");
        let client = member.client();
        self.store.delete_member(&member.id).await?;

        // 1. Lister tous les albums, paginé (requêtes bornées).
        let mut albums = Vec::new();
        let mut offset = 0u32;
        loop {
            let page = with_retry("getAlbumList2", || {
                client.get_album_list2(AlbumListType::AlphabeticalByName, PAGE_SIZE, offset)
            })
            .await?;
            let n = page.albums.len() as u32;
            tracing::debug!(member = %member.id, offset, n, "page d'albums");
            if n == 0 {
                break;
            }
            albums.extend(page.albums);
            if n < PAGE_SIZE {
                break;
            }
            offset += n;
        }
        tracing::info!(member = %member.id, albums = albums.len(), "albums à scanner");

        // 2. `getAlbum` par album, concurrence bornée ; upsert des morceaux.
        let sem = Arc::new(Semaphore::new(ALBUM_CONCURRENCY));
        let mut set: JoinSet<Result<(usize, usize)>> = JoinSet::new();
        for album in &albums {
            let client = client.clone();
            let store = self.store.clone();
            let member_id = member.id.clone();
            let sem = sem.clone();
            let album_id = album.id.clone();
            set.spawn(async move {
                let _permit = sem.acquire_owned().await.expect("semaphore");
                let detail = with_retry("getAlbum", || client.get_album(&album_id)).await?;
                let mut entries = Vec::with_capacity(detail.song.len());
                for song in &detail.song {
                    let mbid = song.music_brainz_id.clone().map(MusicBrainzId);
                    let match_status = if mbid.is_some() {
                        MatchStatus::ExactMbid
                    } else {
                        // Pas de MBID (Subsonic pur) : fallback heuristique
                        // titre/artiste/année, tracé mode dégradé.
                        MatchStatus::Heuristic
                    };
                    entries.push(IndexEntry {
                        mbid,
                        member: member_id.clone(),
                        local_id: LocalId(song.id.clone()),
                        title: song.title.clone(),
                        artist: song
                            .artist
                            .clone()
                            .unwrap_or_else(|| detail.artist.clone().unwrap_or_default()),
                        album: song.album.clone().unwrap_or_else(|| detail.name.clone()),
                        year: song.year.or(detail.year),
                        match_status,
                    });
                }
                let degraded = entries
                    .iter()
                    .filter(|e| e.match_status.is_degraded())
                    .count();
                let count = entries.len();
                // Une transaction par album (commit groupé, cf. upsert_batch).
                store.upsert_batch(&entries).await?;
                Ok((count, degraded))
            });
        }
        let mut count = 0usize;
        let mut degraded = 0usize;
        while let Some(res) = set.join_next().await {
            match res {
                Ok(Ok((c, d))) => {
                    count += c;
                    degraded += d;
                }
                Ok(Err(e)) => {
                    tracing::warn!(member = %member.id, error = %e, "album sauté après échec définitif");
                }
                Err(e) => {
                    tracing::warn!(member = %member.id, error = %e, "tâche de scan interrompue");
                }
            }
        }
        tracing::info!(
            member = %member.id,
            entries = count,
            degraded,
            "scan du membre terminé (mode dégradé = sans MBID)"
        );
        Ok(count)
    }

    /// Scanne tous les membres **sains** du cluster. Un membre dégradé
    /// (`ping` KO) est sauté : aucune requête ne lui est adressée, les requêtes
    /// du Hub dégradent proprement (invariant §4).
    pub async fn scan_all(&self, registry: &Registry) -> Result<()> {
        for member in registry.members().await {
            if !member.is_available() {
                tracing::warn!(member = %member.id, "scan sauté : membre dégradé (ping KO)");
                continue;
            }
            if let Err(e) = self.scan_member(&member).await {
                tracing::warn!(member = %member.id, error = %e, "scan du membre en échec");
            }
        }
        Ok(())
    }
}
