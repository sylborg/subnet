//! Moteur de requêtes v1 : lecture dans l'index global pré-calculé.
//!
//! La réconciliation (issue #10 / C2) se résout **à la lecture** : les
//! résultats sont groupés par `entry_key` (MBID prioritaire, fallback
//! heuristique sinon), chaque groupe contribue une seule occurrence
//! représentative (politique de source, issue #11) — **aucune fusion
//! destructive** : toutes les occurrences restent requêtables
//! ([`QueryEngine::occurrences_of`], [`QueryEngine::content_group`]).

use std::collections::HashMap;
use std::sync::Arc;

use serde::Serialize;

use crate::domain::{ComposedId, MemberId, MusicBrainzId};
use crate::error::{Error, Result};
use crate::index::model::IndexEntry;
use crate::index::reconcile::{group_by_entry_key, ContentGroup};
use crate::index::store::IndexStore;
use crate::registry::Registry;

use super::policy::{select_source, MemberView, SourcePolicy};

/// Facteur de sur-lecture de `search` : les doublons inter-membres d'un même
/// groupe peuvent occuper les premières places du LIKE — on lit plus que
/// `song_count` et on dédoublonne ensuite par groupe (cluster fermé de petite
/// taille, v1 ; à paginer si un gros cluster sature).
const SEARCH_OVERFETCH: i64 = 4;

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

    /// `search3` agrégé : interroge l'index global, **dédoublonne par groupe
    /// de réconciliation** (issue #10 / C2) : MBID d'abord (`entry_key`
    /// `mbid:<uuid>`), fallback heuristique sinon (`heur:<…>`). Chaque groupe
    /// contribue une seule occurrence, la représentative ([`Self::pick_source`]
    /// — membres `down` exclus, filtre dur). Les autres occurrences du groupe
    /// restent requêtables via [`Self::occurrences_of`].
    pub async fn search3(
        &self,
        query: &str,
        _artist_count: i64,
        _album_count: i64,
        song_count: i64,
    ) -> Result<SearchResults> {
        // Sur-lecture : les doublons d'un même groupe peuvent occuper les
        // premières places du résultat LIKE.
        let overfetch = (song_count.max(1) * SEARCH_OVERFETCH).max(50);
        let raw = self.store.search(query, overfetch).await?;
        let groups = group_by_entry_key(raw);
        let mut songs: Vec<IndexEntry> = Vec::new();
        for g in groups {
            if let Some(rep) = self.pick_source(g.occurrences).await {
                songs.push(rep);
                if songs.len() as i64 >= song_count {
                    break;
                }
            }
            // Groupe dont tous les membres sont down : sauté (dégradation
            // propre, invariant §4).
        }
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

    /// **Provenance requêtable** (critère C2 « aucune fusion destructive ») :
    /// toutes les occurrences du même contenu que l'occurrence `id` —
    /// résolu via son `entry_key` (MBID ou clé heuristique), chaque occurrence
    /// avec sa provenance `(member, local_id)` intacte.
    pub async fn occurrences_of(&self, id: &ComposedId) -> Result<Vec<IndexEntry>> {
        let key = self
            .store
            .entry_key_of(id)
            .await?
            .ok_or_else(|| Error::BadRequest(format!("id inconnu de l'index : {id}")))?;
        self.store.find_by_entry_key(&key).await
    }

    /// Groupe de réconciliation complet d'une occurrence : statut, score et
    /// toutes les occurrences (provenances). `None` si l'occurrence est
    /// inconnue de l'index.
    pub async fn content_group(&self, id: &ComposedId) -> Result<Option<ContentGroup>> {
        let Some(key) = self.store.entry_key_of(id).await? else {
            return Ok(None);
        };
        let occurrences = self.store.find_by_entry_key(&key).await?;
        Ok(group_by_entry_key(occurrences).into_iter().next())
    }
}
