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

use crate::client::models::AlbumListType;
use crate::domain::{ComposedId, LocalId, MemberId, MusicBrainzId};
use crate::error::{Error, Result};
use crate::index::model::{EntryKind, IndexEntry};
use crate::index::reconcile::{group_by_entry_key, ContentGroup};
use crate::index::store::IndexStore;
use crate::registry::Registry;

use super::policy::{select_source, MemberView, SourcePolicy};

/// Écart de durée (secondes) toléré entre deux copies d'une même piste (deux
/// encodages d'un même fichier s'arrondissent différemment).
const COPY_DURATION_TOLERANCE: i64 = 2;

/// Masque les copies d'une piste dans un album (le membre en déclare deux
/// fichiers) : même disque, même numéro, mêmes titre et artiste, même durée.
/// Sans numéro ni durée, rien n'est masqué. La première occurrence est gardée ;
/// l'index conserve toutes les lignes.
fn without_copies(tracks: Vec<IndexEntry>) -> Vec<IndexEntry> {
    let mut seen: HashMap<(i64, i64, String, String), Vec<i64>> = HashMap::new();
    tracks
        .into_iter()
        .filter(|t| {
            let (Some(track), Some(duration)) = (t.media.track, t.media.duration) else {
                return true;
            };
            let key = (
                t.media.disc.unwrap_or(1),
                track,
                t.title.to_lowercase(),
                t.artist.to_lowercase(),
            );
            let durations = seen.entry(key).or_default();
            let copy = durations
                .iter()
                .any(|d| (d - duration).abs() <= COPY_DURATION_TOLERANCE);
            if !copy {
                durations.push(duration);
            }
            !copy
        })
        .collect()
}

#[derive(Debug, Serialize)]
pub struct SearchResults {
    /// Artistes matchant (occurrences représentatives, kind=artist).
    pub artists: Vec<IndexEntry>,
    /// Albums matchant (occurrences représentatives, kind=album).
    pub albums: Vec<IndexEntry>,
    /// Morceaux matchant (occurrences représentatives, kind=track).
    pub songs: Vec<IndexEntry>,
}

/// Vue des membres servant à départager les occurrences d'un même contenu.
struct Sources<'a> {
    states: HashMap<MemberId, MemberView>,
    order: Vec<MemberId>,
    policy: &'a SourcePolicy,
}

impl Sources<'_> {
    fn pick(&self, candidates: &[IndexEntry]) -> Option<IndexEntry> {
        select_source(candidates, &self.states, self.policy, &self.order)
    }

    /// Occurrence à **exposer** pour un groupe (browse, issue #14 / D2) :
    /// l'occurrence représentative ; si **tous** les membres du groupe sont
    /// `down`, repli sur la première occurrence dans l'ordre du manifeste —
    /// l'index est un cache lisible même membre down (invariant §5).
    fn display(&self, occurrences: &[IndexEntry]) -> Option<IndexEntry> {
        self.pick(occurrences).or_else(|| {
            occurrences
                .iter()
                .min_by_key(|e| {
                    self.order
                        .iter()
                        .position(|m| m == &e.member)
                        .unwrap_or(usize::MAX)
                })
                .cloned()
        })
    }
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
        self.sources().await.pick(&candidates)
    }

    /// État des membres, lu **une fois par requête** : le relire pour chaque
    /// groupe coûte trop cher sur un grand index.
    async fn sources(&self) -> Sources<'_> {
        let members = self.registry.members().await;
        let states = members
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
        Sources {
            states,
            order: self.registry.manifest_order(),
            policy: &self.policy,
        }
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
        let pages = [(0, artist_count), (0, album_count), (0, song_count)];
        self.search3_page(query, pages).await
    }

    /// [`Self::search3`] paginé : `(offset, count)` pour les artistes, les
    /// albums puis les morceaux. Une requête vide (ou `""`, envoyée par
    /// certains clients) parcourt tout l'index : c'est ainsi qu'ils se
    /// synchronisent.
    pub async fn search3_page(&self, query: &str, pages: [(i64, i64); 3]) -> Result<SearchResults> {
        // **Métrique query** (issue #22 / F1) : durée + volumétrie du résultat.
        let started = std::time::Instant::now();
        let query = if query == "\"\"" { "" } else { query };
        // Tous les résultats sont lus : une page n'est stable que découpée
        // dans la liste complète, dédoublonnée.
        let raw = self.store.search(query, i64::MAX).await?;
        let mut found: [Vec<IndexEntry>; 3] = Default::default();
        let sources = self.sources().await;
        for g in group_by_entry_key(raw) {
            // Filtre dur : membres down exclus (un groupe all-down est sauté).
            let Some(rep) = sources.pick(&g.occurrences) else {
                continue;
            };
            let slot = match rep.kind {
                EntryKind::Artist => 0,
                EntryKind::Album => 1,
                EntryKind::Track => 2,
            };
            found[slot].push(rep);
        }
        for (list, (offset, count)) in found.iter_mut().zip(pages) {
            list.sort_by_cached_key(|e| {
                (
                    e.artist.to_lowercase(),
                    e.album.to_lowercase(),
                    e.title.to_lowercase(),
                    e.composed_id().to_string(),
                )
            });
            *list = std::mem::take(list)
                .into_iter()
                .skip(offset.max(0) as usize)
                .take(count.max(0) as usize)
                .collect();
        }
        let [artists, albums, songs] = found;
        let results = artists.len() + albums.len() + songs.len();
        tracing::info!(metric = "query.search3", query_len = %query.len(), results, duration_ms = started.elapsed().as_millis() as u64, "recherche dans l'index global");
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
    /// ou `None` si l'id est inconnu de l'index. Si le membre porte cet id
    /// pour plusieurs types, `prefer` départage.
    async fn occurrences_of_key(
        &self,
        id: &ComposedId,
        prefer: EntryKind,
    ) -> Result<Option<Vec<IndexEntry>>> {
        let mut own = self.store.find_by_composed(id).await?;
        own.sort_by_key(|e| e.kind != prefer);
        let Some(own) = own.into_iter().next() else {
            return Ok(None);
        };
        let mut occurrences = self.store.find_by_entry_key(&own.entry_key).await?;
        // Un album et un morceau homonymes partagent la clé heuristique.
        occurrences.retain(|e| e.kind == own.kind);
        Ok(Some(occurrences))
    }

    /// Nombre de morceaux des `albums` demandés (copies masquées), clé
    /// `(member, local_id)` : alimente `songCount` des listes d'albums
    /// (`getAlbumList*`, `getArtist`, `search3`) comme `getAlbum` le fait pour
    /// son album. Seuls les morceaux de ces albums sont lus.
    pub async fn track_counts<'a>(
        &self,
        albums: impl IntoIterator<Item = &'a IndexEntry>,
    ) -> Result<HashMap<(MemberId, LocalId), i64>> {
        let mut wanted: HashMap<MemberId, Vec<LocalId>> = HashMap::new();
        for a in albums {
            wanted
                .entry(a.member.clone())
                .or_default()
                .push(a.local_id.clone());
        }
        let mut by_album: HashMap<(MemberId, LocalId), Vec<IndexEntry>> = HashMap::new();
        for (member, parents) in wanted {
            for t in self.store.find_tracks_of(&member, &parents).await? {
                if let Some(p) = t.parent_local_id.clone() {
                    by_album.entry((member.clone(), p)).or_default().push(t);
                }
            }
        }
        Ok(by_album
            .into_iter()
            .map(|(album, tracks)| (album, without_copies(tracks).len() as i64))
            .collect())
    }

    /// Occurrences représentatives d'un `kind` entier, dédoublonnées par
    /// groupe de réconciliation (`entry_key`).
    async fn representatives_of_kind(&self, kind: EntryKind) -> Result<Vec<IndexEntry>> {
        let raw = self.store.find_by_kind(kind, i64::MAX).await?;
        let mut out = Vec::new();
        let sources = self.sources().await;
        for g in group_by_entry_key(raw) {
            if let Some(rep) = sources.display(&g.occurrences) {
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

    /// `getAlbumList` / `getAlbumList2` : albums du cluster, dédoublonnés par
    /// groupe de réconciliation, ordonnés selon `list_type` :
    ///
    /// - `random` : mélange seedé (`seed` injecté, comme `getRandomSongs`) ;
    /// - `newest` : date d'ajout (`created`) décroissante, inconnue en dernier ;
    /// - `alphabeticalByName` / `alphabeticalByArtist` ;
    /// - `byYear` : années de `from_year` à `to_year` inclusives, ordre
    ///   décroissant si `from_year > to_year` (spec) ; album sans année exclu ;
    /// - `byGenre`, `recent`, `frequent`, `highest`, `starred` : liste vide.
    ///   Le Hub n'indexe ni genre ni historique d'écoute ou favoris (les
    ///   `scrobble` sont acquittés sans être stockés) : une liste vide est
    ///   honnête, la même liste sous un autre nom ne l'est pas.
    pub async fn album_list(
        &self,
        list_type: AlbumListType,
        from_year: Option<i64>,
        to_year: Option<i64>,
        seed: u64,
    ) -> Result<Vec<IndexEntry>> {
        let mut albums = self.representatives_of_kind(EntryKind::Album).await?;
        // Ordre de base déterministe ; les tris suivants sont stables.
        albums.sort_by(|a, b| {
            a.artist
                .to_lowercase()
                .cmp(&b.artist.to_lowercase())
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
        });
        match list_type {
            AlbumListType::AlphabeticalByArtist => {}
            AlbumListType::AlphabeticalByName => albums.sort_by_key(|a| a.title.to_lowercase()),
            AlbumListType::Random => shuffle(&mut albums, seed),
            AlbumListType::Newest => {
                albums.sort_by(|a, b| b.media.created.cmp(&a.media.created));
            }
            AlbumListType::ByYear => {
                let from = from_year.unwrap_or(i64::MIN);
                let to = to_year.unwrap_or(i64::MAX);
                let (lo, hi) = (from.min(to), from.max(to));
                albums.retain(|a| a.year.is_some_and(|y| (lo..=hi).contains(&y)));
                albums.sort_by_key(|a| a.year);
                if from > to {
                    albums.reverse();
                }
            }
            AlbumListType::ByGenre
            | AlbumListType::Recent
            | AlbumListType::Frequent
            | AlbumListType::Highest
            | AlbumListType::Starred => albums.clear(),
        }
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
        let Some(occurrences) = self.occurrences_of_key(id, parent_kind).await? else {
            return Ok(None);
        };
        if occurrences.first().is_none_or(|e| e.kind != parent_kind) {
            return Ok(None);
        }
        let sources = self.sources().await;
        let Some(parent) = sources.display(&occurrences) else {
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
        // Parents légitimes : l'occurrence **demandée** elle-même, plus les
        // occurrences du même groupe sur d'autres membres (même entité
        // dupliquée ailleurs). Une occurrence du groupe sur le MÊME membre
        // avec un autre local_id est une autre entité (faux positif de
        // réconciliation) : ses enfants ne doivent pas se mélanger (bug
        // Substreamer : morceaux d'un autre album affichés dans la page album).
        let mut parents: std::collections::HashSet<(MemberId, LocalId)> =
            std::collections::HashSet::new();
        parents.insert((id.member.clone(), id.local.clone()));
        for occ in &occurrences {
            if occ.member != id.member {
                parents.insert((occ.member.clone(), occ.local_id.clone()));
            }
        }
        // Le dédoublonnage ne fusionne que des copies d'un même contenu sur
        // des membres différents : les occurrences d'un groupe qui partagent
        // le parent local de la représentative sont des enfants distincts
        // (ex. plusieurs pistes « Untitled » d'un album, même
        // titre/artiste/année) et restent toutes exposées.
        let mut reps = Vec::new();
        for g in group_by_entry_key(children) {
            // Le représentant est choisi parmi les seules occurrences rangées
            // sous un parent légitime : sinon un contenu dont la source
            // préférée est sur un autre album disparaîtrait de celui-ci.
            let mut occ = g.occurrences;
            occ.retain(|e| {
                e.parent_local_id
                    .as_ref()
                    .is_some_and(|p| parents.contains(&(e.member.clone(), p.clone())))
            });
            if let Some(rep) = sources.display(&occ) {
                reps.extend(occ.into_iter().filter(|e| e.member == rep.member));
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
    /// dédoublonnés, triés par disque puis numéro de piste (disque absent =
    /// 1, piste absente en fin de disque), puis titre.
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
        songs.sort_by_key(|e| {
            (
                e.media.disc.unwrap_or(1),
                e.media.track.unwrap_or(i64::MAX),
                e.title.to_lowercase(),
            )
        });
        Ok(Some((album, without_copies(songs))))
    }

    /// **Provenance requêtable** (critère C2 « aucune fusion destructive ») :
    /// toutes les occurrences du même contenu que l'occurrence `id` —
    /// résolu via son `entry_key` (MBID ou clé heuristique), chaque occurrence
    /// avec sa provenance `(member, local_id)` intacte.
    pub async fn occurrences_of(
        &self,
        id: &ComposedId,
        prefer: EntryKind,
    ) -> Result<Vec<IndexEntry>> {
        self.occurrences_of_key(id, prefer)
            .await?
            .ok_or_else(|| Error::BadRequest(format!("id inconnu de l'index : {id}")))
    }

    /// Groupe de réconciliation complet d'une occurrence : statut, score et
    /// toutes les occurrences (provenances). `None` si l'occurrence est
    /// inconnue de l'index.
    pub async fn content_group(
        &self,
        id: &ComposedId,
        prefer: EntryKind,
    ) -> Result<Option<ContentGroup>> {
        let Some(occurrences) = self.occurrences_of_key(id, prefer).await? else {
            return Ok(None);
        };
        Ok(group_by_entry_key(occurrences).into_iter().next())
    }

    /// `getRandomSongs` (noyau Subsonic 1.13+ — onglet « Titres » d'Ultrasonic) :
    /// `size` morceaux tirés au hasard dans l'index global, dédoublonnés par
    /// groupe de réconciliation (occurrence représentative via
    /// l'occurrence affichable), filtres `fromYear`/`toYear` inclusifs sur
    /// l'année. `genre` et `musicFolderId` ne sont pas indexés en v1 : non
    /// filtrés (dégradation propre documentée).
    ///
    /// Le tirage aléatoire utilise un PRNG interne seedé : `seed` est injecté
    /// par l'appelant (tests déterministes ; prod seedé depuis `OsRng`).
    pub async fn random_songs(
        &self,
        size: usize,
        from_year: Option<i64>,
        to_year: Option<i64>,
        seed: u64,
    ) -> Result<Vec<IndexEntry>> {
        let raw = self.store.find_by_kind(EntryKind::Track, i64::MAX).await?;
        let mut out: Vec<IndexEntry> = Vec::new();
        let sources = self.sources().await;
        for g in group_by_entry_key(raw) {
            let Some(rep) = sources.display(&g.occurrences) else {
                continue;
            };
            if !year_in_range(rep.year, from_year, to_year) {
                continue;
            }
            out.push(rep);
        }
        shuffle(&mut out, seed);
        out.truncate(size);
        Ok(out)
    }
}

/// PRNG interne minimal (xorshift64*) : pas de dépendance `rand` — le seed est
/// injecté (déterministe en test, `OsRng` en production).
struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

/// Filtre `fromYear`/`toYear` inclusif de `getRandomSongs` : une entrée sans
/// année connue est gardée (on ne filtre que ce qu'on connaît).
fn year_in_range(year: Option<i64>, from_year: Option<i64>, to_year: Option<i64>) -> bool {
    match year {
        Some(y) => !from_year.is_some_and(|f| y < f) && !to_year.is_some_and(|t| y > t),
        None => true,
    }
}

/// Mélange de Fisher-Yates avec le PRNG seedé.
fn shuffle<T>(slice: &mut [T], seed: u64) {
    // 0 est un point fixe de xorshift : seed de secours constant non nul.
    const FALLBACK_SEED: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut rng = XorShift(if seed == 0 { FALLBACK_SEED } else { seed });
    for i in (1..slice.len()).rev() {
        let j = (rng.next() % (i as u64 + 1)) as usize;
        slice.swap(i, j);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::LocalId;
    use crate::index::model::MatchStatus;

    fn track(local: &str, title: &str, year: Option<i64>) -> IndexEntry {
        IndexEntry {
            kind: EntryKind::Track,
            mbid: None,
            member: MemberId("m1".into()),
            local_id: LocalId(local.into()),
            parent_local_id: Some(LocalId("al-1".into())),
            title: title.into(),
            artist: "Artiste A".into(),
            album: "Album Un".into(),
            year,
            match_status: MatchStatus::Heuristic,
            entry_key: format!("heur:{}", title.to_lowercase()),
            score: None,
            media: Default::default(),
        }
    }

    #[test]
    fn shuffle_est_deterministe_pour_un_seed_donne() {
        let mut a: Vec<u32> = (0..50).collect();
        let mut b = a.clone();
        shuffle(&mut a, 42);
        shuffle(&mut b, 42);
        assert_eq!(a, b, "même seed → même permutation");
        let mut c = (0..50).collect::<Vec<u32>>();
        shuffle(&mut c, 43);
        assert_ne!(a, c, "seed différent → permutation différente");
        let mut sorted = a.clone();
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            (0..50).collect::<Vec<u32>>(),
            "permutation sans perte"
        );
    }

    #[test]
    fn shuffle_seed_zero_ne_bloque_pas() {
        let mut a: Vec<u32> = (0..10).collect();
        shuffle(&mut a, 0);
        let mut sorted = a.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..10).collect::<Vec<u32>>());
    }

    /// Filtre `fromYear`/`toYear` inclusif ; une entrée sans année est gardée.
    #[test]
    fn year_in_range_borne_inclusives() {
        assert!(!year_in_range(Some(1999), Some(2000), Some(2020)));
        assert!(year_in_range(Some(2000), Some(2000), Some(2020)));
        assert!(year_in_range(Some(2020), Some(2000), Some(2020)));
        assert!(!year_in_range(Some(2021), Some(2000), Some(2020)));
        assert!(
            year_in_range(None, Some(2000), Some(2020)),
            "année inconnue gardée"
        );
        assert!(year_in_range(Some(1999), None, None));
    }

    #[test]
    fn track_helper_sane() {
        let t = track("so-1", "Love Song", Some(2020));
        assert_eq!(t.composed_id().to_string(), "m1.so-1");
    }
}
