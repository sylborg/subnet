//! Moteur de requêtes v1 : lecture dans l'index global pré-calculé.
//!
//! La réconciliation (issue #10 / C2) se résout **à la lecture** : les
//! résultats sont groupés par `entry_key` (MBID prioritaire, fallback
//! heuristique sinon), chaque groupe contribue une seule occurrence
//! représentative (politique de source, issue #11) — **aucune fusion
//! destructive** : toutes les occurrences restent requêtables
//! ([`QueryEngine::occurrences_of`], [`QueryEngine::content_group`]).

use std::collections::{HashMap, HashSet};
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
    /// Membres pouvant servir un contenu (non `down`).
    fn available(&self) -> Vec<MemberId> {
        self.states
            .iter()
            .filter(|(_, v)| v.status.is_available())
            .map(|(id, _)| id.clone())
            .collect()
    }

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
        let sources = self.sources().await;
        // Un groupe présent seulement sur des membres `down` n'est pas servable.
        let members = sources.available();
        let kinds = [EntryKind::Artist, EntryKind::Album, EntryKind::Track];
        let mut found: [Vec<IndexEntry>; 3] = Default::default();
        for ((list, kind), (offset, count)) in found.iter_mut().zip(kinds).zip(pages) {
            if count <= 0 {
                continue;
            }
            let keys = self
                .store
                .search_keys(query, kind, &members, offset, count)
                .await?;
            let rows = self
                .store
                .find_by_keys(query, kind, &members, &keys)
                .await?;
            *list = in_key_order(&keys, rows, |occ| sources.pick(occ));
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

    /// Nombre de morceaux des `albums` demandés, clé `(member, local_id)` :
    /// alimente `songCount` des listes d'albums (`getAlbumList*`, `getArtist`,
    /// `search3`). Compte **sur tout le cluster** — occurrences du même
    /// groupe de réconciliation sur les autres membres comprises, copies de
    /// fichiers masquées — exactement comme [`Self::album_songs`] : la liste
    /// et la page `getAlbum` affichent le même nombre. Seuls les morceaux
    /// des albums demandés sont lus.
    pub async fn track_counts<'a>(
        &self,
        albums: impl IntoIterator<Item = &'a IndexEntry>,
    ) -> Result<HashMap<(MemberId, LocalId), i64>> {
        let albums: Vec<&IndexEntry> = albums.into_iter().collect();
        self.group_child_counts(&albums, EntryKind::Album, EntryKind::Track)
            .await
    }

    /// Nombre d'albums des `artists` demandés, clé `(member, local_id)` :
    /// alimente `albumCount` des listes d'artistes (`getArtists`, `search3`).
    /// Compte dédoublonné par groupe de réconciliation, comme
    /// [`Self::artist_albums`]. Seuls les albums de ces artistes sont lus.
    pub async fn album_counts<'a>(
        &self,
        artists: impl IntoIterator<Item = &'a IndexEntry>,
    ) -> Result<HashMap<(MemberId, LocalId), i64>> {
        let artists: Vec<&IndexEntry> = artists.into_iter().collect();
        self.group_child_counts(&artists, EntryKind::Artist, EntryKind::Album)
            .await
    }

    /// Nombre d'enfants dédoublonnés des entrées `entries` (de type `kind`),
    /// par entrée demandée. Même logique que [`Self::detail_with_children`] :
    /// enfants de **toutes** les occurrences du groupe (pas seulement le membre
    /// de l'entrée demandée), dédoublonnage par `entry_key`, parents légitimes
    /// uniquement ; les copies d'un même fichier ne sont masquées que pour les
    /// morceaux, comme dans le détail. Lecture par lots : une requête par 500
    /// clés / parents, pas une par entrée.
    async fn group_child_counts(
        &self,
        entries: &[&IndexEntry],
        kind: EntryKind,
        child_kind: EntryKind,
    ) -> Result<HashMap<(MemberId, LocalId), i64>> {
        let mut out = HashMap::new();
        if entries.is_empty() {
            return Ok(out);
        }
        let sources = self.sources().await;
        // Occurrences de chaque groupe demandé, lues en un lot.
        let keys: Vec<String> = entries.iter().map(|e| e.entry_key.clone()).collect();
        let occurrences = self.store.find_by_entry_keys(&keys).await?;
        // Parents légitimes de chaque entrée demandée : elle-même, plus les
        // occurrences du même groupe sur les **autres** membres (même règle
        // que `detail_with_children` : une occurrence du groupe sur le MÊME
        // membre avec un autre local_id est une autre entité, ses enfants ne
        // se mélangent pas).
        let mut parents: Vec<HashSet<(MemberId, LocalId)>> = Vec::with_capacity(entries.len());
        for e in entries {
            let mut set = HashSet::new();
            set.insert((e.member.clone(), e.local_id.clone()));
            for occ in occurrences
                .iter()
                .filter(|o| o.kind == kind && o.entry_key == e.entry_key)
            {
                if occ.member != e.member {
                    set.insert((occ.member.clone(), occ.local_id.clone()));
                }
            }
            parents.push(set);
        }
        // Enfants de tous les parents de toutes les entrées demandées, par
        // membre, en lots.
        let mut wanted: HashMap<MemberId, Vec<LocalId>> = HashMap::new();
        for set in &parents {
            for (m, l) in set {
                wanted.entry(m.clone()).or_default().push(l.clone());
            }
        }
        let mut by_parent: HashMap<(MemberId, LocalId), Vec<IndexEntry>> = HashMap::new();
        for (member, ps) in wanted {
            for c in self
                .store
                .find_children_of(&member, &ps, child_kind)
                .await?
            {
                if let Some(p) = c.parent_local_id.clone() {
                    by_parent.entry((member.clone(), p)).or_default().push(c);
                }
            }
        }
        for (i, e) in entries.iter().enumerate() {
            let children: Vec<IndexEntry> = parents[i]
                .iter()
                .flat_map(|p| by_parent.get(p).cloned().unwrap_or_default())
                .collect();
            let reps = dedup_children(&sources, children, &parents[i]);
            let n = if child_kind == EntryKind::Track {
                without_copies(reps).len()
            } else {
                reps.len()
            };
            out.insert((e.member.clone(), e.local_id.clone()), n as i64);
        }
        Ok(out)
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
    ///   Le Hub n'indexe ni genre ni historique d'écoute ou favoris (la facade
    ///   sert ces quatre derniers depuis la bibliothèque de rattachement) : une
    ///   liste vide est honnête, la même liste sous un autre nom ne l'est pas.
    pub async fn album_list(
        &self,
        list_type: AlbumListType,
        from_year: Option<i64>,
        to_year: Option<i64>,
        seed: u64,
        offset: usize,
        size: usize,
    ) -> Result<Vec<IndexEntry>> {
        // Le mélange a besoin de toutes les clés ; les autres ordres sont
        // paginés par la base.
        let random = list_type == AlbumListType::Random;
        let (skip, take) = if random {
            (0, i64::MAX as u64)
        } else {
            (offset as u64, size as u64)
        };
        let mut keys = self
            .store
            .album_keys(
                list_type,
                from_year,
                to_year,
                skip.min(i64::MAX as u64),
                take,
            )
            .await?;
        if random {
            shuffle(&mut keys, seed);
            keys = keys.into_iter().skip(offset).take(size).collect();
        }
        self.displayed(EntryKind::Album, &keys).await
    }

    /// Occurrence à exposer de chaque contenu de `keys`, dans cet ordre
    /// (lisible même si ses membres sont `down`).
    pub async fn displayed(&self, kind: EntryKind, keys: &[String]) -> Result<Vec<IndexEntry>> {
        let sources = self.sources().await;
        let members: Vec<MemberId> = sources.states.keys().cloned().collect();
        let rows = self.store.find_by_keys("", kind, &members, keys).await?;
        Ok(in_key_order(keys, rows, |occ| sources.display(occ)))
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
        // dédoublonnage inter-membres par entry_key (logique partagée avec
        // les compteurs : [`Self::group_child_counts`]).
        let mut children = Vec::new();
        for occ in &occurrences {
            children.extend(
                self.store
                    .find_children_of(&occ.member, std::slice::from_ref(&occ.local_id), child_kind)
                    .await?,
            );
        }
        // Parents légitimes : l'occurrence **demandée** elle-même, plus les
        // occurrences du même groupe sur d'autres membres (même entité
        // dupliquée ailleurs). Une occurrence du groupe sur le MÊME membre
        // avec un autre local_id est une autre entité (faux positif de
        // réconciliation) : ses enfants ne doivent pas se mélanger (bug
        // Substreamer : morceaux d'un autre album affichés dans la page album).
        let mut parents: HashSet<(MemberId, LocalId)> = HashSet::new();
        parents.insert((id.member.clone(), id.local.clone()));
        for occ in &occurrences {
            if occ.member != id.member {
                parents.insert((occ.member.clone(), occ.local_id.clone()));
            }
        }
        let reps = dedup_children(&sources, children, &parents);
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
        let mut keys = self.store.track_keys(from_year, to_year).await?;
        shuffle(&mut keys, seed);
        keys.truncate(size);
        self.displayed(EntryKind::Track, &keys).await
    }
}

/// Enfants dédoublonnés d'un groupe : regroupés par `entry_key`, restreints
/// aux parents légitimes `parents`, occurrence représentative choisie par
/// [`Sources::display`], puis **toutes** les occurrences du même membre que la
/// représentative retenues. Le dédoublonnage ne fusionne que des copies d'un
/// même contenu sur des membres différents : les occurrences d'un groupe qui
/// partagent le parent local de la représentative sont des enfants distincts
/// (ex. plusieurs pistes « Untitled » d'un album, même titre/artiste/année) et
/// restent toutes exposées. Pour les morceaux, les copies d'un même fichier
/// sont masquées ensuite par [`without_copies`]. Partagé entre le détail
/// ([`QueryEngine::detail_with_children`]) et les compteurs
/// ([`QueryEngine::group_child_counts`]) : liste et détail affichent le même
/// nombre.
fn dedup_children(
    sources: &Sources,
    children: Vec<IndexEntry>,
    parents: &HashSet<(MemberId, LocalId)>,
) -> Vec<IndexEntry> {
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
    reps
}

/// Une occurrence par clé, choisie par `pick`, dans l'ordre de `keys`.
fn in_key_order(
    keys: &[String],
    rows: Vec<IndexEntry>,
    pick: impl Fn(&[IndexEntry]) -> Option<IndexEntry>,
) -> Vec<IndexEntry> {
    let mut by_key: HashMap<String, IndexEntry> = group_by_entry_key(rows)
        .into_iter()
        .filter_map(|g| Some((g.entry_key, pick(&g.occurrences)?)))
        .collect();
    keys.iter().filter_map(|k| by_key.remove(k)).collect()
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

    #[test]
    fn track_helper_sane() {
        let t = track("so-1", "Love Song", Some(2020));
        assert_eq!(t.composed_id().to_string(), "m1.so-1");
    }
}
