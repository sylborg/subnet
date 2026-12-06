//! Scans périodiques des membres (alimentation de l'index global).
//!
//! Parcours noyau Subsonic 1.13+ uniquement : `getArtists` → `getArtist` →
//! `getAlbum` → morceaux. Réconciliation par `musicBrainzId` quand il est
//! présent ; sinon **fallback heuristique** (titre/artiste/année), entrée
//! tracée `MatchStatus::Heuristic` = mode dégradé (invariant §5) — chemin
//! nominal pour un membre Subsonic pur sans MBID.

use crate::domain::{LocalId, MusicBrainzId};
use crate::error::Result;
use crate::index::model::{IndexEntry, MatchStatus};
use crate::registry::member::Member;
use crate::registry::Registry;

use super::store::IndexStore;

pub struct Scanner {
    store: IndexStore,
}

impl Scanner {
    pub fn new(store: IndexStore) -> Self {
        Self { store }
    }

    /// Scanne un membre via l'API (noyau 1.13+ uniquement) et alimente
    /// l'index global. Rescan complet : les entrées du membre sont d'abord
    /// supprimées (l'index est un cache, invariant §5). Retourne le nombre
    /// de morceaux indexés. Une erreur sur un artiste/album dégrade localement
    /// (on saute l'élément) sans faire tomber le scan.
    pub async fn scan_member(&self, member: &Member) -> Result<usize> {
        tracing::info!(member = %member.id, "scan du membre démarré");
        let client = member.client();
        self.store.delete_member(&member.id).await?;
        let artists = client.get_artists().await?;
        let mut count = 0usize;
        let mut degraded = 0usize;
        for index in &artists.index {
            for artist in &index.artist {
                let detail = match client.get_artist(&artist.id).await {
                    Ok(d) => d,
                    Err(e) => {
                        tracing::warn!(member = %member.id, artist = %artist.id, error = %e, "getArtist en échec, artiste sauté");
                        continue;
                    }
                };
                for album in &detail.album {
                    let album_detail = match client.get_album(&album.id).await {
                        Ok(d) => d,
                        Err(e) => {
                            tracing::warn!(member = %member.id, album = %album.id, error = %e, "getAlbum en échec, album sauté");
                            continue;
                        }
                    };
                    for song in &album_detail.song {
                        let mbid = song.music_brainz_id.clone().map(MusicBrainzId);
                        let match_status = if mbid.is_some() {
                            MatchStatus::ExactMbid
                        } else {
                            // Pas de MBID (Subsonic pur) : fallback heuristique
                            // titre/artiste/année, tracé mode dégradé.
                            MatchStatus::Heuristic
                        };
                        if match_status.is_degraded() {
                            degraded += 1;
                        }
                        let entry = IndexEntry {
                            mbid,
                            member: member.id.clone(),
                            local_id: LocalId(song.id.clone()),
                            title: song.title.clone(),
                            artist: song.artist.clone().unwrap_or_else(|| artist.name.clone()),
                            album: song
                                .album
                                .clone()
                                .unwrap_or_else(|| album_detail.name.clone()),
                            year: song.year.or(album_detail.year),
                            match_status,
                        };
                        self.store.upsert(&entry).await?;
                        count += 1;
                    }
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
            if !member.healthy {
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
