//! Table `index_entries` (index global) : requêtes par **query builder SeaORM
//! typé** (plus de SQL brut) + conversions entity ↔ [`IndexEntry`].

use sea_orm::sea_query::{ExprTrait, LikeExpr, OnConflict};
use sea_orm::{
    ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    TransactionTrait,
};

use crate::domain::{ComposedId, LocalId, MemberId, MusicBrainzId};
use crate::error::{Error, Result};

use super::super::model::{IndexEntry, MatchStatus};
use super::entity::index_entry;
use super::IndexStore;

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

/// Domaine → entity (insert/upsert).
impl From<&IndexEntry> for index_entry::ActiveModel {
    fn from(e: &IndexEntry) -> Self {
        index_entry::ActiveModel {
            member: Set(e.member.to_string()),
            local_id: Set(e.local_id.to_string()),
            mbid: Set(e.mbid.as_ref().map(|m| m.to_string())),
            title: Set(e.title.clone()),
            artist: Set(e.artist.clone()),
            album: Set(e.album.clone()),
            year: Set(e.year),
            match_status: Set(match_status_str(e.match_status).to_string()),
        }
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
    Ok(IndexEntry {
        mbid: m.mbid.map(MusicBrainzId),
        member: MemberId(m.member),
        local_id: LocalId(m.local_id),
        title: m.title,
        artist: m.artist,
        album: m.album,
        year: m.year,
        match_status,
    })
}

/// Colonnes mises à jour en cas de conflit (upsert sur la clé composée).
const UPSERT_COLUMNS: [index_entry::Column; 6] = [
    index_entry::Column::Mbid,
    index_entry::Column::Title,
    index_entry::Column::Artist,
    index_entry::Column::Album,
    index_entry::Column::Year,
    index_entry::Column::MatchStatus,
];

impl IndexStore {
    pub async fn upsert(&self, e: &IndexEntry) -> Result<()> {
        self.upsert_batch(std::slice::from_ref(e)).await
    }

    /// Upsert d'un lot d'entrées dans **une seule transaction** (un commit
    /// pour tout le lot) : indispensable pour la perf du scan (~10k+ entrées).
    pub async fn upsert_batch(&self, entries: &[IndexEntry]) -> Result<()> {
        // Invariant (docs/ai/invariants.md §1) : la provenance stockée en base
        // respecte le schéma d'encodage — un segment invalide (vide, avec '.'
        // ou un espace) est rejeté, jamais écrit.
        for e in entries {
            e.composed_id().validate().map_err(|err| {
                Error::Config(format!("id composé non stockable en base : {err}"))
            })?;
        }
        let models: Vec<index_entry::ActiveModel> = entries.iter().map(Into::into).collect();
        let txn = self.db.begin().await?;
        for m in models {
            index_entry::Entity::insert(m)
                .on_conflict(
                    OnConflict::columns([
                        index_entry::Column::Member,
                        index_entry::Column::LocalId,
                    ])
                    .update_columns(UPSERT_COLUMNS)
                    .to_owned(),
                )
                .exec(&txn)
                .await?;
        }
        txn.commit().await?;
        Ok(())
    }

    /// Toutes les occurrences d'un MBID sur le cluster.
    pub async fn find_by_mbid(&self, mbid: &MusicBrainzId) -> Result<Vec<IndexEntry>> {
        let rows = index_entry::Entity::find()
            .filter(index_entry::Column::Mbid.eq(mbid.to_string()))
            .all(&self.db)
            .await?;
        rows.into_iter().map(entry_from_model).collect()
    }

    /// Occurrence exacte d'un ID composé.
    pub async fn find_by_composed(&self, id: &ComposedId) -> Result<Vec<IndexEntry>> {
        let rows = index_entry::Entity::find()
            .filter(index_entry::Column::Member.eq(id.member.to_string()))
            .filter(index_entry::Column::LocalId.eq(id.local.to_string()))
            .all(&self.db)
            .await?;
        rows.into_iter().map(entry_from_model).collect()
    }

    /// Supprime toutes les entrées d'un membre (rescan complet : l'index est
    /// un cache, pas une source de vérité — invariant §5). Retourne le nombre
    /// de lignes supprimées. Appelé aussi quand un membre quitte le cluster,
    /// pour ne pas laisser d'entrées orphelines persistantes.
    pub async fn delete_member(&self, member: &MemberId) -> Result<u64> {
        let res = index_entry::Entity::delete_many()
            .filter(index_entry::Column::Member.eq(member.to_string()))
            .exec(&self.db)
            .await?;
        Ok(res.rows_affected)
    }

    /// Purge les entrées des membres **absents du manifeste** (invariant §5 :
    /// pas d'orphelines). Appelée au démarrage du Hub (issue #54 / C7) : un
    /// membre retiré du manifeste ne laisse aucune entrée derrière lui.
    /// Retourne le nombre de lignes supprimées.
    pub async fn purge_absent_members(&self, members: &[MemberId]) -> Result<u64> {
        let res = if members.is_empty() {
            // Manifeste vide : aucun membre attendu, tout est orphelin.
            index_entry::Entity::delete_many().exec(&self.db).await?
        } else {
            let keep: Vec<String> = members.iter().map(|m| m.to_string()).collect();
            index_entry::Entity::delete_many()
                .filter(index_entry::Column::Member.is_not_in(keep))
                .exec(&self.db)
                .await?
        };
        Ok(res.rows_affected)
    }

    /// Nombre total d'entrées de l'index.
    pub async fn count(&self) -> Result<i64> {
        let n = index_entry::Entity::find().count(&self.db).await?;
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

    /// Recherche plein texte simple sur titre/artiste/album.
    ///
    /// Issue #56 (C9) : les jokers LIKE de la requête utilisateur (`%`, `_`)
    /// sont **échappés** et la clause `ESCAPE '|'` est posée — une recherche
    /// « 100% » ne matche plus tout le catalogue.
    pub async fn search(&self, query: &str, limit: i64) -> Result<Vec<IndexEntry>> {
        let like = format!("%{}%", escape_like(query));
        let pat = LikeExpr::new(like).escape('|');
        let rows = index_entry::Entity::find()
            .filter(
                index_entry::Column::Title
                    .like(pat.clone())
                    .or(index_entry::Column::Artist.like(pat.clone()))
                    .or(index_entry::Column::Album.like(pat)),
            )
            .order_by_asc(index_entry::Column::Artist)
            .order_by_asc(index_entry::Column::Album)
            .order_by_asc(index_entry::Column::Title)
            .limit(limit as u64)
            .all(&self.db)
            .await?;
        rows.into_iter().map(entry_from_model).collect()
    }
}
