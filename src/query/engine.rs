//! Moteur de requêtes v1 : lecture dans l'index global pré-calculé.

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;

use crate::domain::{ComposedId, MemberId, MusicBrainzId};
use crate::error::Result;
use crate::index::model::IndexEntry;
use crate::index::store::IndexStore;
use crate::registry::Registry;

use super::policy::{select_source, MemberView, SourcePolicy};

#[derive(Debug, Serialize)]
pub struct SearchResults {
    pub artists: Vec<String>,
    pub albums: Vec<String>,
    pub songs: Vec<IndexEntry>,
}

pub struct QueryEngine {
    store: IndexStore,
    registry: Arc<Registry>,
    policy: SourcePolicy,
}

impl QueryEngine {
    pub fn new(store: IndexStore, registry: Arc<Registry>, policy: SourcePolicy) -> Self {
        Self {
            store,
            registry,
            policy,
        }
    }

    /// Choisit l'**occurrence représentative** parmi les candidats d'un même
    /// contenu (issue #11 / C3) : membres `down` exclus (filtre dur), puis
    /// critères de `source_policy`, puis ordre du manifeste. Résolu à la
    /// lecture — aucun ré-index nécessaire pour réordonner.
    pub async fn pick_source(&self, candidates: Vec<IndexEntry>) -> Option<IndexEntry> {
        let members = self.registry.members().await;
        let states: HashMap<MemberId, MemberView> = members
            .iter()
            .map(|m| {
                (
                    m.id.clone(),
                    MemberView {
                        transport: m.transport,
                        status: m.status,
                    },
                )
            })
            .collect();
        let order = self.registry.manifest_order();
        select_source(&candidates, &states, &self.policy, &order)
    }

    /// Occurrence représentative d'un contenu par son MBID (déduplication
    /// inter-membres, C2/C3) : `None` si le MBID est inconnu ou si tous les
    /// membres le détenant sont `down`.
    pub async fn representative_for_mbid(
        &self,
        mbid: &MusicBrainzId,
    ) -> Result<Option<IndexEntry>> {
        let occurrences = self.store.find_by_mbid(mbid).await?;
        Ok(self.pick_source(occurrences).await)
    }

    /// `search3` agrégé : interroge l'index global, dédoublonne par MBID.
    pub async fn search3(
        &self,
        query: &str,
        _artist_count: i64,
        _album_count: i64,
        song_count: i64,
    ) -> Result<SearchResults> {
        let songs = self.store.search(query, song_count).await?;
        let mut artists: Vec<String> = songs.iter().map(|s| s.artist.clone()).collect();
        artists.sort();
        artists.dedup();
        let mut albums: Vec<String> = songs.iter().map(|s| s.album.clone()).collect();
        albums.sort();
        albums.dedup();
        Ok(SearchResults {
            artists,
            albums,
            songs,
        })
    }

    /// Localise les occurrences d'un contenu (entrée du routeur de flux).
    pub async fn resolve(&self, id: &ComposedId) -> Result<Vec<IndexEntry>> {
        self.store.find_by_composed(id).await
    }
}
