//! Table `index_entries` (index global) : requêtes par **query builder SeaORM
//! typé** (SQL brut réservé
//! au filtre plein texte, ADR 0006) + conversions entity ↔ [`IndexEntry`].
//!
//! **Réconciliation à l'écriture** (issue #10 / C2) : [`IndexStore::upsert_batch`]
//! calcule pour chaque entrée sa clé de regroupement `entry_key` (`mbid:<uuid>`
//! ou `heur:<…>` normalisés), les formes normalisées `title_norm`/`artist_norm`,
//! et pour les entrées sans MBID le **score** du meilleur candidat heuristique
//! (titre/artiste/année normalisés) + le statut (`heuristic` / `weak_match`).

use std::collections::{HashMap, HashSet};

use sea_orm::sea_query::{Expr, ExprTrait, Func, LikeExpr, OnConflict};
use sea_orm::{
    ColumnTrait, EntityTrait, Order, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Select,
    Set, TransactionTrait,
};

use crate::client::models::AlbumListType;
use crate::domain::{ComposedId, LocalId, MemberId, MusicBrainzId};
use crate::error::{Error, Result};

use super::super::model::{EntryKind, IndexEntry, MatchStatus, MediaInfo};
use super::super::reconcile;
use super::entity::{index_entry, member_state};
use super::IndexStore;

/// Borne des occurrences de même titre/artiste relues à la réconciliation.
const HEURISTIC_CANDIDATES: i64 = 1_000;

/// Sérialisation du type d'entité en base (ADR 0002 : `artist | album | track`).
fn kind_str(k: EntryKind) -> &'static str {
    k.as_str()
}

/// Lecture stricte du type d'entité (même règle que `match_status`,
/// issue #55 / C8) : une valeur inconnue en base est une donnée corrompue,
/// l'erreur est tracée et propagée, jamais assimilée silencieusement.
fn kind_from_str(s: &str, member: &str, local_id: &str) -> Result<EntryKind> {
    match s {
        "artist" => Ok(EntryKind::Artist),
        "album" => Ok(EntryKind::Album),
        "track" => Ok(EntryKind::Track),
        other => {
            tracing::error!(
                member, local_id, kind = %other,
                "kind inconnu en base (donnée corrompue)"
            );
            Err(Error::Store(sea_orm::DbErr::Custom(format!(
                "kind inconnu en base : {other}"
            ))))
        }
    }
}

/// Purge par génération dans une transaction appelante (issue #9) : voir
/// [`IndexStore::purge_stale_entries`].
pub(crate) async fn purge_stale_entries_raw(
    db: &impl sea_orm::ConnectionTrait,
    member: &MemberId,
    scan_id: &str,
) -> Result<u64> {
    let res = index_entry::Entity::delete_many()
        .filter(index_entry::Column::Member.eq(member.to_string()))
        .filter(index_entry::Column::ScanId.ne(scan_id))
        .exec(db)
        .await?;
    Ok(res.rows_affected)
}

/// Échappe les jokers LIKE (`%`, `_`) et le caractère d'échappement `|`
/// lui-même dans un motif destiné à `LIKE … ESCAPE '|'` (issue #56 / C9).
fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '|' | '%' | '_') {
            out.push('|');
        }
        out.push(c);
    }
    out
}

/// Sérialisation du statut de match en base.
fn match_status_str(s: MatchStatus) -> &'static str {
    match s {
        MatchStatus::ExactMbid => "exact_mbid",
        MatchStatus::Heuristic => "heuristic",
        MatchStatus::WeakMatch => "weak_match",
    }
}

/// Domaine → entity (insert/upsert), avec la génération de scan courante
/// (`scan_id`, issue #9) — interne, jamais exposée dans l'API. Les formes
/// normalisées sont calculées ici (déterministes, ADR 0002).
fn to_active_model(e: &IndexEntry, scan_id: &str) -> index_entry::ActiveModel {
    index_entry::ActiveModel {
        member: Set(e.member.to_string()),
        local_id: Set(e.local_id.to_string()),
        kind: Set(kind_str(e.kind).to_string()),
        parent_local_id: Set(e.parent_local_id.as_ref().map(|p| p.to_string())),
        mbid: Set(e.mbid.as_ref().map(|m| m.to_string())),
        title: Set(e.title.clone()),
        artist: Set(e.artist.clone()),
        album: Set(e.album.clone()),
        year: Set(e.year),
        match_status: Set(match_status_str(e.match_status).to_string()),
        entry_key: Set(e.entry_key.clone()),
        score: Set(e.score),
        track: Set(e.media.track),
        disc: Set(e.media.disc),
        duration: Set(e.media.duration),
        created: Set(e.media.created.clone()),
        cover_art: Set(e.media.cover_art.clone()),
        title_norm: Set(reconcile::normalize_text(&e.title)),
        artist_norm: Set(reconcile::normalize_text(&e.artist)),
        scan_id: Set(scan_id.to_string()),
    }
}

/// Entity → domaine. **Lecture stricte** (issue #55 / C8) : un
/// `match_status` inconnu en base est une donnée corrompue — l'erreur est
/// tracée (`ERROR`, avec la provenance de la ligne) et propagée ; elle
/// n'est **jamais** assimilée silencieusement à `WeakMatch`.
fn entry_from_model(m: index_entry::Model) -> Result<IndexEntry> {
    let match_status = match m.match_status.as_str() {
        "exact_mbid" => MatchStatus::ExactMbid,
        "heuristic" => MatchStatus::Heuristic,
        "weak_match" => MatchStatus::WeakMatch,
        other => {
            tracing::error!(
                member = %m.member,
                local_id = %m.local_id,
                match_status = %other,
                "match_status inconnu en base (donnée corrompue)"
            );
            return Err(Error::Store(sea_orm::DbErr::Custom(format!(
                "match_status inconnu en base : {other}"
            ))));
        }
    };
    let kind = kind_from_str(&m.kind, &m.member, &m.local_id)?;
    Ok(IndexEntry {
        kind,
        mbid: m.mbid.map(MusicBrainzId),
        member: MemberId(m.member),
        local_id: LocalId(m.local_id),
        parent_local_id: m.parent_local_id.map(LocalId),
        title: m.title,
        artist: m.artist,
        album: m.album,
        year: m.year,
        match_status,
        entry_key: m.entry_key,
        score: m.score,
        media: MediaInfo {
            track: m.track,
            disc: m.disc,
            duration: m.duration,
            created: m.created,
            cover_art: m.cover_art,
        },
    })
}

/// Colonnes mises à jour en cas de conflit (upsert sur la clé composée).
/// `scan_id` est aussi mise à jour : une entrée revue par le scan courant
/// appartient à la génération courante (elle survivra à la purge par génération).
const UPSERT_COLUMNS: [index_entry::Column; 17] = [
    index_entry::Column::ParentLocalId,
    index_entry::Column::Mbid,
    index_entry::Column::Title,
    index_entry::Column::Artist,
    index_entry::Column::Album,
    index_entry::Column::Year,
    index_entry::Column::MatchStatus,
    index_entry::Column::EntryKey,
    index_entry::Column::Score,
    index_entry::Column::Track,
    index_entry::Column::Disc,
    index_entry::Column::Duration,
    index_entry::Column::Created,
    index_entry::Column::CoverArt,
    index_entry::Column::TitleNorm,
    index_entry::Column::ArtistNorm,
    index_entry::Column::ScanId,
];

/// Entrées écrites par transaction dans [`IndexStore::upsert_batch`].
const WRITE_CHUNK: usize = 200;

impl IndexStore {
    pub async fn upsert(&self, e: &IndexEntry, scan_id: &str) -> Result<()> {
        self.upsert_batch(std::slice::from_ref(e), scan_id).await
    }

    /// Réconciliation d'un lot avant écriture (issue #10 / C2) : calcule
    /// `entry_key` sur l'ensemble des occurrences de même
    /// `(kind, title_norm, artist_norm)`, en base et dans le lot
    /// ([`reconcile::assign_entry_keys`]), et pour les entrées **sans MBID** le
    /// `score` du meilleur candidat et le statut (`heuristic`, ou `weak_match`
    /// sous le seuil). Retourne les entrées déjà en base, hors lot, dont la
    /// clé de regroupement change.
    async fn reconcile_batch(&self, entries: &mut [IndexEntry]) -> Result<Vec<IndexEntry>> {
        // `kind` en tête : un album n'est jamais candidat d'un morceau.
        let mut lot: HashMap<(EntryKind, String, String), Vec<usize>> = HashMap::new();
        for (i, e) in entries.iter_mut().enumerate() {
            if e.mbid.is_some() {
                e.score = None;
                e.match_status = MatchStatus::ExactMbid;
            }
            let key = (
                e.kind,
                reconcile::normalize_text(&e.title),
                reconcile::normalize_text(&e.artist),
            );
            lot.entry(key).or_default().push(i);
        }
        let mut rekeyed = Vec::new();
        for ((kind, title, artist), indices) in lot {
            let mut set: Vec<IndexEntry> = indices.iter().map(|&i| entries[i].clone()).collect();
            let in_lot: HashSet<(MemberId, LocalId)> = set
                .iter()
                .map(|e| (e.member.clone(), e.local_id.clone()))
                .collect();
            let base = self
                .find_heuristic_candidates(kind, &title, &artist, HEURISTIC_CANDIDATES)
                .await?;
            set.extend(
                base.into_iter()
                    .filter(|c| !in_lot.contains(&(c.member.clone(), c.local_id.clone()))),
            );
            let before: Vec<String> = set.iter().map(|e| e.entry_key.clone()).collect();
            reconcile::assign_entry_keys(&mut set);
            for (n, &i) in indices.iter().enumerate() {
                let e = &mut entries[i];
                e.entry_key.clone_from(&set[n].entry_key);
                if e.mbid.is_some() {
                    continue;
                }
                let best = set
                    .iter()
                    .filter(|c| c.member != e.member || c.local_id != e.local_id)
                    .map(|c| reconcile::similarity(e, c))
                    .reduce(f64::max);
                e.score = best;
                // Sans candidat : entrée isolée, mode dégradé nominal.
                e.match_status = match best {
                    Some(s) if s < reconcile::WEAK_MATCH_THRESHOLD => MatchStatus::WeakMatch,
                    _ => MatchStatus::Heuristic,
                };
            }
            rekeyed.extend(
                set.into_iter()
                    .zip(before)
                    .skip(indices.len())
                    .filter(|(e, old)| e.entry_key != *old)
                    .map(|(e, _)| e),
            );
        }
        Ok(rekeyed)
    }

    /// Upsert d'un lot d'entrées, par transactions de [`WRITE_CHUNK`] : assez
    /// grosses pour la perf du scan (~10k+ entrées), assez courtes pour que les
    /// autres écritures passent. Lot interrompu : le scan le réécrit en entier.
    /// Toutes les entrées du lot reçoivent le `scan_id` courant.
    /// La réconciliation (entry_key/score/statut, issue #10) est recalculée ici :
    /// c'est le seul point d'écriture de l'index.
    pub async fn upsert_batch(&self, entries: &[IndexEntry], scan_id: &str) -> Result<()> {
        // Invariant (docs/ai/invariants.md §1) : la provenance stockée en base
        // respecte le schéma d'encodage — un segment invalide (vide, avec '.'
        // ou un espace) est rejeté, jamais écrit. Idem pour le parent local.
        for e in entries {
            e.composed_id().validate().map_err(|err| {
                Error::Config(format!("id composé non stockable en base : {err}"))
            })?;
            if let Some(parent) = &e.parent_local_id {
                if !parent.is_valid_segment() {
                    return Err(Error::Config(format!(
                        "parent_local_id non stockable en base : '{parent}'"
                    )));
                }
            }
        }
        let mut reconciled = entries.to_vec();
        let rekeyed = self.reconcile_batch(&mut reconciled).await?;
        let models: Vec<index_entry::ActiveModel> = reconciled
            .iter()
            .map(|e| to_active_model(e, scan_id))
            .collect();
        let mut models = models.into_iter().peekable();
        while models.peek().is_some() {
            let _turn = self.write_turn().await;
            let txn = self.db.begin().await?;
            for m in models.by_ref().take(WRITE_CHUNK) {
                index_entry::Entity::insert(m)
                    .on_conflict(
                        OnConflict::columns([
                            index_entry::Column::Member,
                            index_entry::Column::LocalId,
                            index_entry::Column::Kind,
                        ])
                        .update_columns(UPSERT_COLUMNS)
                        .to_owned(),
                    )
                    .exec(&txn)
                    .await?;
            }
            txn.commit().await?;
        }
        for chunk in rekeyed.chunks(WRITE_CHUNK) {
            let _turn = self.write_turn().await;
            let txn = self.db.begin().await?;
            for e in chunk {
                index_entry::Entity::update_many()
                    .col_expr(
                        index_entry::Column::EntryKey,
                        Expr::value(e.entry_key.as_str()),
                    )
                    .filter(index_entry::Column::Member.eq(e.member.to_string()))
                    .filter(index_entry::Column::LocalId.eq(e.local_id.to_string()))
                    .filter(index_entry::Column::Kind.eq(kind_str(e.kind)))
                    .exec(&txn)
                    .await?;
            }
            txn.commit().await?;
        }
        Ok(())
    }

    /// Purge par génération (issue #9, ADR 0002) : supprime les entrées du
    /// membre qui **n'ont pas été revues** par le scan `scan_id` (elles ont un
    /// autre `scan_id`). Appelée **uniquement en fin de scan complet**, dans la
    /// même transaction que le marquage `complete` (voir
    /// [`IndexStore::complete_scan_tx`]) : un scan interrompu ou en échec ne
    /// purge jamais rien. Retourne le nombre de lignes supprimées.
    pub async fn purge_stale_entries(&self, member: &MemberId, scan_id: &str) -> Result<u64> {
        let _turn = self.write_turn().await;
        let res = purge_stale_entries_raw(&self.db, member, scan_id).await?;
        Ok(res)
    }

    /// Toutes les occurrences d'un MBID sur le cluster.
    pub async fn find_by_mbid(&self, mbid: &MusicBrainzId) -> Result<Vec<IndexEntry>> {
        let rows = self
            .visible()
            .filter(index_entry::Column::Mbid.eq(mbid.to_string()))
            .all(&self.db)
            .await?;
        rows.into_iter().map(entry_from_model).collect()
    }

    /// Toutes les occurrences d'un **groupe de réconciliation** (issue #10 :
    /// doublons inter-membres, même `entry_key` — MBID ou clé heuristique).
    /// Aucune fusion : chaque occurrence garde sa provenance `(member, local_id)`.
    pub async fn find_by_entry_key(&self, entry_key: &str) -> Result<Vec<IndexEntry>> {
        let rows = self
            .visible()
            .filter(index_entry::Column::EntryKey.eq(entry_key))
            .all(&self.db)
            .await?;
        rows.into_iter().map(entry_from_model).collect()
    }

    /// Candidats du fallback heuristique (issue #10) : entrées de même
    /// `(title_norm, artist_norm)`, via l'index composite
    /// `(title_norm, artist_norm, year)` (ADR 0002 option 2).
    pub async fn find_heuristic_candidates(
        &self,
        kind: EntryKind,
        title_norm: &str,
        artist_norm: &str,
        limit: i64,
    ) -> Result<Vec<IndexEntry>> {
        // Filtre aligné sur l'index (kind, title_norm, artist_norm, year) :
        // sans `kind` en tête, SQLite balaierait toute la table à chaque appel.
        let rows = index_entry::Entity::find()
            .filter(index_entry::Column::Kind.eq(kind_str(kind)))
            .filter(index_entry::Column::TitleNorm.eq(title_norm))
            .filter(index_entry::Column::ArtistNorm.eq(artist_norm))
            .limit(limit as u64)
            .all(&self.db)
            .await?;
        rows.into_iter().map(entry_from_model).collect()
    }

    /// Occurrences d'un ID composé : une par type d'entité qui porte cet id
    /// local chez le membre, morceau d'abord.
    pub async fn find_by_composed(&self, id: &ComposedId) -> Result<Vec<IndexEntry>> {
        let rows = self
            .visible()
            .filter(index_entry::Column::Member.eq(id.member.to_string()))
            .filter(index_entry::Column::LocalId.eq(id.local.to_string()))
            .order_by_desc(index_entry::Column::Kind)
            .all(&self.db)
            .await?;
        rows.into_iter().map(entry_from_model).collect()
    }

    /// Entrée d'un membre qui porte la pochette `cover_art` (album d'abord,
    /// puis artiste, puis morceau). À défaut, celle dont c'est l'id local et
    /// qui n'annonce aucune pochette.
    pub async fn find_by_cover_art(&self, id: &ComposedId) -> Result<Option<IndexEntry>> {
        let cover = id.local.to_string();
        let announced = index_entry::Column::CoverArt.eq(cover.clone());
        let by_id = index_entry::Column::LocalId
            .eq(cover)
            .and(index_entry::Column::CoverArt.is_null());
        for condition in [announced, by_id] {
            let row = self
                .visible()
                .filter(index_entry::Column::Member.eq(id.member.to_string()))
                .filter(condition)
                .order_by_asc(index_entry::Column::Kind)
                .order_by_asc(index_entry::Column::LocalId)
                .one(&self.db)
                .await?;
            if let Some(row) = row {
                return entry_from_model(row).map(Some);
            }
        }
        Ok(None)
    }

    /// Supprime toutes les entrées d'un membre **et** son état de scan
    /// (`member_scans`) : appelé quand un membre quitte le cluster, pour ne
    /// pas laisser d'entrées orphelines persistantes (invariant §5). Retourne
    /// le nombre d'entrées supprimées.
    pub async fn delete_member(&self, member: &MemberId) -> Result<u64> {
        let _turn = self.write_turn().await;
        let txn = self.db.begin().await?;
        let res = index_entry::Entity::delete_many()
            .filter(index_entry::Column::Member.eq(member.to_string()))
            .exec(&txn)
            .await?;
        super::scans::delete_scan_raw(&txn, member).await?;
        member_state::Entity::delete_by_id(member.to_string())
            .exec(&txn)
            .await?;
        txn.commit().await?;
        Ok(res.rows_affected)
    }

    /// Purge les entrées des membres **absents du manifeste** (invariant §5 :
    /// pas d'orphelines) ainsi que leur état de scan. Appelée au démarrage du
    /// Hub (issue #54 / C7) : un membre retiré du manifeste ne laisse aucune
    /// entrée derrière lui. Retourne le nombre d'entrées supprimées.
    pub async fn purge_absent_members(&self, members: &[MemberId]) -> Result<u64> {
        let _turn = self.write_turn().await;
        let txn = self.db.begin().await?;
        let res = if members.is_empty() {
            // Manifeste vide : aucun membre attendu, tout est orphelin.
            index_entry::Entity::delete_many().exec(&txn).await?
        } else {
            let keep: Vec<String> = members.iter().map(|m| m.to_string()).collect();
            index_entry::Entity::delete_many()
                .filter(index_entry::Column::Member.is_not_in(keep))
                .exec(&txn)
                .await?
        };
        super::scans::delete_scans_not_in_raw(&txn, members).await?;
        member_state::Entity::delete_many()
            .filter(member_state::Column::Member.is_not_in(members.iter().map(ToString::to_string)))
            .exec(&txn)
            .await?;
        txn.commit().await?;
        Ok(res.rows_affected)
    }

    /// Nombre total d'entrées de l'index.
    pub async fn count(&self) -> Result<i64> {
        let n = index_entry::Entity::find().count(&self.db).await?;
        Ok(n as i64)
    }

    /// Nombre d'entrées d'un membre.
    pub async fn count_member(&self, member: &MemberId) -> Result<i64> {
        let n = index_entry::Entity::find()
            .filter(index_entry::Column::Member.eq(member.to_string()))
            .count(&self.db)
            .await?;
        Ok(n as i64)
    }

    /// Nombre d'entrées d'un membre écrites par une génération de scan donnée
    /// (test/observabilité du scan incrémental, issue #9).
    pub async fn count_by_scan(&self, member: &MemberId, scan_id: &str) -> Result<i64> {
        let n = index_entry::Entity::find()
            .filter(index_entry::Column::Member.eq(member.to_string()))
            .filter(index_entry::Column::ScanId.eq(scan_id))
            .count(&self.db)
            .await?;
        Ok(n as i64)
    }

    /// Nombre d'entrées d'un membre par statut de match (ex. mode dégradé).
    pub async fn count_by_status(&self, member: &MemberId, status: MatchStatus) -> Result<i64> {
        let n = index_entry::Entity::find()
            .filter(index_entry::Column::Member.eq(member.to_string()))
            .filter(index_entry::Column::MatchStatus.eq(match_status_str(status)))
            .count(&self.db)
            .await?;
        Ok(n as i64)
    }

    /// Nombre d'entrées d'un membre par type d'entité (issue #14 / D2).
    pub async fn count_kind(&self, member: &MemberId, kind: EntryKind) -> Result<i64> {
        let n = index_entry::Entity::find()
            .filter(index_entry::Column::Member.eq(member.to_string()))
            .filter(index_entry::Column::Kind.eq(kind_str(kind)))
            .count(&self.db)
            .await?;
        Ok(n as i64)
    }

    /// Toutes les entrées d'un type donné (issue #14 / D2), triées par
    /// `(member, local_id)` — le regroupement par `entry_key` et le choix de
    /// l'occurrence représentative se font à la lecture (QueryEngine).
    pub async fn find_by_kind(&self, kind: EntryKind, limit: i64) -> Result<Vec<IndexEntry>> {
        let rows = self
            .visible()
            .filter(index_entry::Column::Kind.eq(kind_str(kind)))
            .order_by_asc(index_entry::Column::Member)
            .order_by_asc(index_entry::Column::LocalId)
            .limit(limit as u64)
            .all(&self.db)
            .await?;
        rows.into_iter().map(entry_from_model).collect()
    }

    /// Toutes les occurrences d'un ensemble de groupes de réconciliation
    /// (`entry_key`), lues par lots (nombre de paramètres SQL borné) — index
    /// `(kind, entry_key)` (m0008).
    pub async fn find_by_entry_keys(&self, keys: &[String]) -> Result<Vec<IndexEntry>> {
        let mut out = Vec::new();
        for chunk in keys.chunks(500) {
            let rows = self
                .visible()
                .filter(index_entry::Column::EntryKey.is_in(chunk.iter().cloned()))
                .all(&self.db)
                .await?;
            for row in rows {
                out.push(entry_from_model(row)?);
            }
        }
        Ok(out)
    }

    /// Entrées de type `kind` dont le parent local sur `member` est dans
    /// `parents` (albums d'un artiste, morceaux d'un album — issue #14 / D2,
    /// navigation depuis l'index seul), lues par lots (nombre de paramètres
    /// SQL borné) — index `(member, parent_local_id)` (m0007).
    pub async fn find_children_of(
        &self,
        member: &MemberId,
        parents: &[LocalId],
        kind: EntryKind,
    ) -> Result<Vec<IndexEntry>> {
        let mut out = Vec::new();
        for chunk in parents.chunks(500) {
            let rows = self
                .visible()
                .filter(index_entry::Column::Member.eq(member.to_string()))
                .filter(
                    index_entry::Column::ParentLocalId.is_in(chunk.iter().map(ToString::to_string)),
                )
                // Tri en Rust : un `ORDER BY local_id` ferait préférer à
                // SQLite la clé primaire, soit la lecture de toutes les
                // lignes du membre.
                .all(&self.db)
                .await?;
            // Filtre `kind` en Rust : en SQL, SQLite lui préfère l'index
            // `(kind, entry_key)` et relit toutes les entrées de ce type.
            for row in rows.into_iter().filter(|r| r.kind == kind_str(kind)) {
                out.push(entry_from_model(row)?);
            }
        }
        out.sort_by(|a, b| a.local_id.0.cmp(&b.local_id.0));
        Ok(out)
    }

    /// `entry_key` des entrées `kind` de `member` parmi les ids `locals`.
    pub async fn entry_keys_of(
        &self,
        member: &MemberId,
        locals: &[LocalId],
        kind: EntryKind,
    ) -> Result<HashMap<LocalId, String>> {
        let mut out = HashMap::new();
        for chunk in locals.chunks(500) {
            let rows = self
                .visible()
                .filter(index_entry::Column::Member.eq(member.to_string()))
                .filter(index_entry::Column::LocalId.is_in(chunk.iter().map(ToString::to_string)))
                .all(&self.db)
                .await?;
            out.extend(
                rows.into_iter()
                    .filter(|r| r.kind == kind_str(kind))
                    .map(|r| (LocalId(r.local_id), r.entry_key)),
            );
        }
        Ok(out)
    }

    /// Recherche plein texte simple sur titre/artiste/album.
    ///
    /// Issue #56 (C9) : les jokers LIKE de la requête utilisateur (`%`, `_`)
    /// sont **échappés** et la clause `ESCAPE '|'` est posée — une recherche
    /// « 100% » ne matche plus tout le catalogue.
    pub async fn search(&self, query: &str, limit: i64) -> Result<Vec<IndexEntry>> {
        let rows = matching_text(self.visible(), query)
            .order_by_asc(index_entry::Column::Artist)
            .order_by_asc(index_entry::Column::Album)
            .order_by_asc(index_entry::Column::Title)
            .limit(limit as u64)
            .all(&self.db)
            .await?;
        rows.into_iter().map(entry_from_model).collect()
    }

    /// Une page de contenus (`entry_key`) d'un type, parmi les occurrences des
    /// `members` qui matchent `query`, triés par artiste, album puis titre. Le
    /// dédoublonnage, le tri et la pagination restent dans la base : seules les
    /// clés de la page sortent.
    pub async fn search_keys(
        &self,
        query: &str,
        kind: EntryKind,
        members: &[MemberId],
        offset: i64,
        limit: i64,
    ) -> Result<Vec<String>> {
        let lowest = |c: index_entry::Column| Func::min(Expr::col(c));
        Ok(matching(self.visible(), query, kind, members)
            .select_only()
            .column(index_entry::Column::EntryKey)
            .group_by(index_entry::Column::EntryKey)
            .order_by(lowest(index_entry::Column::ArtistNorm), Order::Asc)
            .order_by(Func::lower(lowest(index_entry::Column::Album)), Order::Asc)
            .order_by(lowest(index_entry::Column::TitleNorm), Order::Asc)
            .order_by_asc(index_entry::Column::EntryKey)
            .offset(u64::try_from(offset).unwrap_or(0))
            .limit(u64::try_from(limit).unwrap_or(0))
            .into_tuple()
            .all(&self.db)
            .await?)
    }

    /// Occurrences (mêmes filtres que [`Self::search_keys`]) des contenus
    /// `keys`, lues par lots (nombre de paramètres SQL borné).
    pub async fn find_by_keys(
        &self,
        query: &str,
        kind: EntryKind,
        members: &[MemberId],
        keys: &[String],
    ) -> Result<Vec<IndexEntry>> {
        let mut out = Vec::new();
        for chunk in keys.chunks(500) {
            let rows = matching(self.visible(), query, kind, members)
                .filter(index_entry::Column::EntryKey.is_in(chunk.iter().cloned()))
                .all(&self.db)
                .await?;
            for row in rows {
                out.push(entry_from_model(row)?);
            }
        }
        Ok(out)
    }

    /// Clés des albums dans l'ordre de `list_type`, à partir de `offset`
    /// (`limit` au plus). `random` rend toutes les clés dans un ordre stable :
    /// le mélange se fait chez l'appelant. Les types non indexés (genre,
    /// écoutes, favoris) sont vides.
    pub async fn album_keys(
        &self,
        list_type: AlbumListType,
        from_year: Option<i64>,
        to_year: Option<i64>,
        offset: u64,
        limit: u64,
    ) -> Result<Vec<String>> {
        use index_entry::Column::{ArtistNorm, Created, EntryKey, TitleNorm, Year};
        let lowest = |c: index_entry::Column| Func::min(Expr::col(c));
        let select = self
            .visible()
            .select_only()
            .column(EntryKey)
            .filter(index_entry::Column::Kind.eq(kind_str(EntryKind::Album)))
            .group_by(EntryKey);
        let by_artist = |s: Select<index_entry::Entity>| {
            s.order_by(lowest(ArtistNorm), Order::Asc)
                .order_by(lowest(TitleNorm), Order::Asc)
        };
        let select = match list_type {
            AlbumListType::AlphabeticalByArtist => by_artist(select),
            AlbumListType::AlphabeticalByName => select
                .order_by(lowest(TitleNorm), Order::Asc)
                .order_by(lowest(ArtistNorm), Order::Asc),
            // Date inconnue (NULL) en dernier en ordre décroissant.
            AlbumListType::Newest => {
                by_artist(select.order_by(Func::max(Expr::col(Created)), Order::Desc))
            }
            AlbumListType::ByYear => {
                let from = from_year.unwrap_or(i64::MIN);
                let to = to_year.unwrap_or(i64::MAX);
                let order = if from > to { Order::Desc } else { Order::Asc };
                by_artist(
                    select
                        .filter(Year.between(Ord::min(from, to), Ord::max(from, to)))
                        .order_by(lowest(Year), order),
                )
            }
            AlbumListType::Random => select,
            AlbumListType::ByGenre
            | AlbumListType::Recent
            | AlbumListType::Frequent
            | AlbumListType::Highest
            | AlbumListType::Starred => return Ok(Vec::new()),
        };
        Ok(select
            .order_by_asc(EntryKey)
            .offset(offset)
            .limit(limit)
            .into_tuple()
            .all(&self.db)
            .await?)
    }

    /// Clés de tous les morceaux, filtrés par année : de quoi tirer au hasard
    /// sans charger les entrées.
    pub async fn track_keys(
        &self,
        from_year: Option<i64>,
        to_year: Option<i64>,
    ) -> Result<Vec<String>> {
        let mut select = self
            .visible()
            .select_only()
            .column(index_entry::Column::EntryKey)
            .filter(index_entry::Column::Kind.eq(kind_str(EntryKind::Track)));
        // Une entrée sans année est gardée : on ne filtre que ce qu'on connaît.
        let year = index_entry::Column::Year;
        if let Some(from) = from_year {
            select = select.filter(year.is_null().or(year.gte(from)));
        }
        if let Some(to) = to_year {
            select = select.filter(year.is_null().or(year.lte(to)));
        }
        Ok(select
            .group_by(index_entry::Column::EntryKey)
            .order_by_asc(index_entry::Column::EntryKey)
            .into_tuple()
            .all(&self.db)
            .await?)
    }
}

/// Filtre « contient `query` » sur titre/artiste/album ; une requête vide ne
/// filtre rien. À partir de 3 caractères, par l'index trigramme (ADR 0006) ;
/// en dessous il ne sait pas répondre : `LIKE`, jokers échappés.
fn matching_text(select: Select<index_entry::Entity>, query: &str) -> Select<index_entry::Entity> {
    if query.is_empty() {
        return select;
    }
    if uses_fulltext(query) {
        // Entre guillemets, la requête est un texte littéral, pas la syntaxe FTS5.
        let phrase = format!("\"{}\"", query.replace('"', "\"\""));
        return select.filter(Expr::cust_with_values(
            "index_entries.rowid IN (SELECT rowid FROM index_fts WHERE index_fts MATCH ?)",
            [phrase],
        ));
    }
    let pat = LikeExpr::new(format!("%{}%", escape_like(query))).escape('|');
    select.filter(
        index_entry::Column::Title
            .like(pat.clone())
            .or(index_entry::Column::Artist.like(pat.clone()))
            .or(index_entry::Column::Album.like(pat)),
    )
}

/// L'index trigramme répond à partir de 3 caractères ; un octet nul
/// tronquerait la chaîne FTS5.
fn uses_fulltext(query: &str) -> bool {
    query.chars().count() >= 3 && !query.contains('\0')
}

fn matching(
    base: Select<index_entry::Entity>,
    query: &str,
    kind: EntryKind,
    members: &[MemberId],
) -> Select<index_entry::Entity> {
    // Avec l'index plein texte, SQLite doit partir de ses `rowid` : le `+`
    // lui retire les index sur `kind` et `member`, qu'il préfère sinon (un
    // mot courant coûtait alors des secondes).
    let column = |c: index_entry::Column, unindexed: &'static str| {
        if uses_fulltext(query) {
            Expr::cust(unindexed)
        } else {
            Expr::col((index_entry::Entity, c))
        }
    };
    let select = base
        .filter(column(index_entry::Column::Kind, "+index_entries.kind").eq(kind_str(kind)))
        .filter(
            column(index_entry::Column::Member, "+index_entries.member")
                .is_in(members.iter().map(ToString::to_string)),
        );
    matching_text(select, query)
}
