//! Moteur de requêtes v1 : lecture dans l'index global pré-calculé.

use serde::Serialize;

use crate::domain::ComposedId;
use crate::error::Result;
use crate::index::model::IndexEntry;
use crate::index::store::IndexStore;

#[derive(Debug, Serialize)]
pub struct SearchResults {
    pub artists: Vec<String>,
    pub albums: Vec<String>,
    pub songs: Vec<IndexEntry>,
}

pub struct QueryEngine {
    store: IndexStore,
}

impl QueryEngine {
    pub fn new(store: IndexStore) -> Self {
        Self { store }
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
