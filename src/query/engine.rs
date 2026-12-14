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
use crate::index::model::{EntryKind, IndexEntry};
use crate::index::reconcile::{group_by_entry_key, ContentGroup};
use crate::index::store::IndexStore;
use crate::registry::Registry;

use super::policy::{select_source, MemberView, SourcePolicy};

/// Facteur de sur-lecture de `search` : les doublons inter-membres d'un même
/// groupe peuvent occuper les premières places du LIKE — on lit plus que
/// `song_count` et on dédoublonne ensuite par groupe (cluster fermé de petite
/// taille, v1 ; à paginer si un gros cluster sature).
const SEARCH_OVERFETCH: i64 = 4;

/// Borne de lecture des agrégats de browse (issue #14 / D2) : on lit tout un
/// `kind` puis on dédoublonne par groupe — acceptable pour un cluster fermé
/// de petite taille (v1).
const BROWSE_OVERFETCH: i64 = 10_000;

#[derive(Debug, Serialize)]
pub struct SearchResults {
    /// Artistes matchant (occurrences représentatives, kind=artist).
    pub artists: Vec<IndexEntry>,
    /// Albums matchant (occurrences représentatives, kind=album).
    pub albums: Vec<IndexEntry>,
    /// Morceaux matchant (occurrences représentatives, kind=track).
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

    /// `search3` agrégé (issue #15 / D3) : interroge l'index global,
    /// **dédoublonne par groupe de réconciliation** (issue #10 / C2) : MBID
    /// d'abord (`entry_key` `mbid:<uuid>`), fallback heuristique sinon
    /// (`heur:<…>`). Chaque groupe contribue une seule occurrence, la
    /// représentative ([`Self::pick_source`] — membres `down` exclus, filtre
    /// dur : un groupe présent uniquement sur des membres `down` est sauté,
    /// son contenu n'est plus servable). Les résultats sont répartis par
    /// `kind` (artist/album/track) et limités par `artistCount`/`albumCount`/
    /// `songCount`. Les autres occurrences restent requêtables via
    /// [`Self::occurrences_of`].
    pub async fn search3(
        &self,
        query: &str,
        artist_count: i64,
        album_count: i64,
        song_count: i64,
    ) -> Result<SearchResults> {
        // Sur-lecture : les doublons d'un même groupe peuvent occuper les
        // premières places du résultat LIKE.
        let max_count = artist_count.max(album_count).max(song_count).max(1);
        let overfetch = (max_count * SEARCH_OVERFETCH).max(50);
        let raw = self.store.search(query, overfetch).await?;
        let mut artists: Vec<IndexEntry> = Vec::new();
        let mut albums: Vec<IndexEntry> = Vec::new();
        let mut songs: Vec<IndexEntry> = Vec::new();
        for g in group_by_entry_key(raw) {
            // Filtre dur : membres down exclus (un groupe all-down est sauté).
            let Some(rep) = self.pick_source(g.occurrences).await else {
                continue;
            };
            match rep.kind {
                EntryKind::Artist if (artists.len() as i64) < artist_count => artists.push(rep),
                EntryKind::Album if (albums.len() as i64) < album_count => albums.push(rep),
                EntryKind::Track if (songs.len() as i64) < song_count => songs.push(rep),
                _ => {}
            }
        }
        artists.sort_by_key(|a| a.title.to_lowercase());
        albums.sort_by(|a, b| {
            a.artist
                .to_lowercase()
                .cmp(&b.artist.to_lowercase())
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        });
        // songs : tri (artist, album, title) imposé par la requête store.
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

    /// Occurrences du groupe de réconciliation de `id` (via son `entry_key`),
    /// ou `None` si l'id est inconnu de l'index.
    async fn occurrences_of_key(&self, id: &ComposedId) -> Result<Option<Vec<IndexEntry>>> {
        let Some(key) = self.store.entry_key_of(id).await? else {
            return Ok(None);
        };
        Ok(Some(self.store.find_by_entry_key(&key).await?))
    }

    /// Occurrence à **exposer** pour un groupe (browse, issue #14 / D2) :
    /// l'occurrence représentative (membres disponibles d'abord, politique de
    /// source, ordre du manifeste) ; si **tous** les membres du groupe sont
    /// `down`, repli sur la première occurrence dans l'ordre du manifeste —
    /// l'index est un cache lisible même membre down (invariant §5).
    async fn display_source(&self, occurrences: Vec<IndexEntry>) -> Option<IndexEntry> {
        if let Some(rep) = self.pick_source(occurrences.clone()).await {
            return Some(rep);
        }
        let order = self.registry.manifest_order();
        let mut occ = occurrences;
        occ.sort_by_key(|e| {
            order
                .iter()
                .position(|m| m == &e.member)
                .unwrap_or(usize::MAX)
        });
        occ.into_iter().next()
    }

    /// Occurrences représentatives d'un `kind` entier, dédoublonnées par
    /// groupe de réconciliation (`entry_key`).
    async fn representatives_of_kind(&self, kind: EntryKind) -> Result<Vec<IndexEntry>> {
        let raw = self.store.find_by_kind(kind, BROWSE_OVERFETCH).await?;
        let mut out = Vec::new();
        for g in group_by_entry_key(raw) {
            if let Some(rep) = self.display_source(g.occurrences).await {
                out.push(rep);
            }
        }
        Ok(out)
    }

    /// `getArtists` (issue #14 / D2) : artistes du cluster, dédoublonnés par
    /// groupe de réconciliation, triés par nom.
    pub async fn list_artists(&self) -> Result<Vec<IndexEntry>> {
        let mut artists = self.representatives_of_kind(EntryKind::Artist).await?;
        artists.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| {
                    a.composed_id()
                        .to_string()
                        .cmp(&b.composed_id().to_string())
                })
        });
        Ok(artists)
    }

    /// `getAlbumList` / `getAlbumList2` (issue #14 / D2) : albums du cluster,
    /// dédoublonnés par groupe de réconciliation, triés par
    /// `(artiste, nom)` (les autres critères de tri sont ramenés à celui-ci
    /// en v1).
    pub async fn list_albums(&self) -> Result<Vec<IndexEntry>> {
        let mut albums = self.representatives_of_kind(EntryKind::Album).await?;
        albums.sort_by(|a, b| {
            a.artist
                .to_lowercase()
                .cmp(&b.artist.to_lowercase())
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        });
        Ok(albums)
    }

    /// Détail d'une entité (`parent_kind`) + ses enfants (`child_kind`) sur
    /// **tout le cluster**, dédoublonnés par groupe de réconciliation :
    /// l'occurrence représentative de l'entité, et pour chaque occurrence de
    /// l'entité ses enfants (parent local) regroupés puis représentatifs.
    /// `None` si l'id est inconnu de l'index ou ne désigne pas `parent_kind`.
    async fn detail_with_children(
        &self,
        id: &ComposedId,
        parent_kind: EntryKind,
        child_kind: EntryKind,
    ) -> Result<Option<(IndexEntry, Vec<IndexEntry>)>> {
        let Some(occurrences) = self.occurrences_of_key(id).await? else {
            return Ok(None);
        };
        if occurrences.first().is_none_or(|e| e.kind != parent_kind) {
            return Ok(None);
        }
        let Some(parent) = self.display_source(occurrences.clone()).await else {
            return Ok(None);
        };
        // Enfants de chaque occurrence de l'entité (parent local), puis
        // dédoublonnage inter-membres par entry_key.
        let mut children = Vec::new();
        for occ in &occurrences {
            children.extend(
                self.store
                    .find_children(&occ.member, &occ.local_id, child_kind)
                    .await?,
            );
        }
        let mut reps = Vec::new();
        for g in group_by_entry_key(children) {
            if let Some(rep) = self.display_source(g.occurrences).await {
                reps.push(rep);
            }
        }
        Ok(Some((parent, reps)))
    }

    /// `getArtist?id=<id composé>` (issue #14 / D2) : l'artiste (occurrence
    /// représentative) + ses albums sur **tout le cluster**, dédoublonnés.
    /// `None` si l'id est inconnu de l'index ou ne désigne pas un artiste.
    pub async fn artist_albums(
        &self,
        id: &ComposedId,
    ) -> Result<Option<(IndexEntry, Vec<IndexEntry>)>> {
        let Some((artist, mut albums)) = self
            .detail_with_children(id, EntryKind::Artist, EntryKind::Album)
            .await?
        else {
            return Ok(None);
        };
        albums.sort_by(|a, b| {
            a.artist
                .to_lowercase()
                .cmp(&b.artist.to_lowercase())
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        });
        Ok(Some((artist, albums)))
    }

    /// `getAlbum?id=<id composé>` (issue #14 / D2) : l'album (occurrence
    /// représentative) + ses morceaux sur **tout le cluster**,
    /// dédoublonnés, triés par id local (ordre du membre).
    /// `None` si l'id est inconnu de l'index ou ne désigne pas un album.
    pub async fn album_songs(
        &self,
        id: &ComposedId,
    ) -> Result<Option<(IndexEntry, Vec<IndexEntry>)>> {
        let Some((album, mut songs)) = self
            .detail_with_children(id, EntryKind::Album, EntryKind::Track)
            .await?
        else {
            return Ok(None);
        };
        songs.sort_by(|a, b| a.local_id.0.cmp(&b.local_id.0));
        Ok(Some((album, songs)))
    }

    /// **Provenance requêtable** (critère C2 « aucune fusion destructive ») :
    /// toutes les occurrences du même contenu que l'occurrence `id` —
    /// résolu via son `entry_key` (MBID ou clé heuristique), chaque occurrence
    /// avec sa provenance `(member, local_id)` intacte.
    pub async fn occurrences_of(&self, id: &ComposedId) -> Result<Vec<IndexEntry>> {
        self.occurrences_of_key(id)
            .await?
            .ok_or_else(|| Error::BadRequest(format!("id inconnu de l'index : {id}")))
    }

    /// Groupe de réconciliation complet d'une occurrence : statut, score et
    /// toutes les occurrences (provenances). `None` si l'occurrence est
    /// inconnue de l'index.
    pub async fn content_group(&self, id: &ComposedId) -> Result<Option<ContentGroup>> {
        let Some(occurrences) = self.occurrences_of_key(id).await? else {
            return Ok(None);
        };
        Ok(group_by_entry_key(occurrences).into_iter().next())
    }
}
