//! Requêtes de statistiques de l'index global (issue #12 / C4) : **query
//! builder SeaORM uniquement** (`COUNT`, `COUNT DISTINCT`, `GROUP BY … HAVING`),
//! zéro SQL brut, aucune dépendance lourde. Modèles et affichage :
//! [`crate::index::stats`].

use sea_orm::sea_query::{Expr, ExprTrait};
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect};

use crate::domain::MemberId;
use crate::error::Result;

use super::super::model::{EntryKind, MatchStatus};
use super::super::stats::{DuplicateGroup, IndexStats, MemberIndexStats};
use super::entity::index_entry;
use super::IndexStore;

/// Nombre de doublons inter-membres affichés en détail (triés par nombre de
/// membres desc) — le total est compté à part, sans limite.
const DUPLICATE_DETAIL_LIMIT: u64 = 50;

impl IndexStore {
    /// Membres ayant au moins une entrée dans l'index (distinct, triés).
    pub async fn distinct_members(&self) -> Result<Vec<MemberId>> {
        let rows = index_entry::Entity::find()
            .select_only()
            .column(index_entry::Column::Member)
            .distinct()
            .order_by_asc(index_entry::Column::Member)
            .into_tuple::<String>()
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(MemberId).collect())
    }

    /// `COUNT(DISTINCT col)` global ou restreint à un membre.
    async fn count_distinct(
        &self,
        col: index_entry::Column,
        member: Option<&MemberId>,
    ) -> Result<i64> {
        let mut q = index_entry::Entity::find()
            .select_only()
            .column_as(Expr::col(col).count_distinct(), "n");
        if let Some(m) = member {
            q = q.filter(index_entry::Column::Member.eq(m.to_string()));
        }
        let v = q.into_tuple::<i64>().one(&self.db).await?;
        Ok(v.unwrap_or(0))
    }

    /// `COUNT(DISTINCT col)` en excluant un `kind` (issue #14 / D2) : les
    /// albums sont comptés hors entrées `artist` (dont la colonne `album` est
    /// vide), les artistes sont les entités `kind=artist`.
    async fn count_distinct_excluding_kind(
        &self,
        col: index_entry::Column,
        member: Option<&MemberId>,
        excluded: EntryKind,
    ) -> Result<i64> {
        let mut q = index_entry::Entity::find()
            .select_only()
            .column_as(Expr::col(col).count_distinct(), "n")
            .filter(index_entry::Column::Kind.ne(excluded.as_str()));
        if let Some(m) = member {
            q = q.filter(index_entry::Column::Member.eq(m.to_string()));
        }
        let v = q.into_tuple::<i64>().one(&self.db).await?;
        Ok(v.unwrap_or(0))
    }

    /// `COUNT(*)` des entrées d'un membre avec un MBID (`mbid IS NOT NULL`).
    async fn count_with_mbid(&self, member: Option<&MemberId>) -> Result<i64> {
        let mut q = index_entry::Entity::find().filter(index_entry::Column::Mbid.is_not_null());
        if let Some(m) = member {
            q = q.filter(index_entry::Column::Member.eq(m.to_string()));
        }
        Ok(q.count(&self.db).await? as i64)
    }

    /// `COUNT(*)` des entrées d'un statut donné (global).
    async fn count_status_global(&self, status: MatchStatus) -> Result<i64> {
        let s = match status {
            MatchStatus::ExactMbid => "exact_mbid",
            MatchStatus::Heuristic => "heuristic",
            MatchStatus::WeakMatch => "weak_match",
        };
        let n = index_entry::Entity::find()
            .filter(index_entry::Column::MatchStatus.eq(s))
            .count(&self.db)
            .await?;
        Ok(n as i64)
    }

    /// Statistiques d'un membre : entrées, albums/artistes distincts,
    /// couverture MBID et répartition des statuts de match.
    pub async fn member_stats(&self, member: &MemberId) -> Result<MemberIndexStats> {
        let entries = self.count_member(member).await?;
        let albums = self
            .count_distinct_excluding_kind(
                index_entry::Column::Album,
                Some(member),
                EntryKind::Artist,
            )
            .await?;
        let artists = self
            .count_distinct(index_entry::Column::Artist, Some(member))
            .await?;
        let with_mbid = self.count_with_mbid(Some(member)).await?;
        let exact_mbid = self.count_by_status(member, MatchStatus::ExactMbid).await?;
        let heuristic = self.count_by_status(member, MatchStatus::Heuristic).await?;
        let weak_match = self.count_by_status(member, MatchStatus::WeakMatch).await?;
        let mbid_coverage_pct = if entries > 0 {
            with_mbid as f64 * 100.0 / entries as f64
        } else {
            0.0
        };
        Ok(MemberIndexStats {
            member: member.clone(),
            entries,
            albums,
            artists,
            with_mbid,
            mbid_coverage_pct,
            exact_mbid,
            heuristic,
            weak_match,
        })
    }

    /// Groupes de réconciliation présents sur **plus d'un membre**
    /// (doublons inter-membres, issue #10), avec métadonnées lisibles :
    /// `(entry_key, membres, occurrences, mbid, titre, artiste, année)`,
    /// triés par nombre de membres desc. `GROUP BY entry_key HAVING
    /// COUNT(DISTINCT member) > 1` ; `MIN` ignore les NULL (mbid absent).
    #[allow(clippy::type_complexity)]
    pub async fn duplicate_group_keys(
        &self,
    ) -> Result<
        Vec<(
            String,
            i64,
            i64,
            Option<String>,
            String,
            String,
            Option<i64>,
        )>,
    > {
        let rows = index_entry::Entity::find()
            .select_only()
            .column(index_entry::Column::EntryKey)
            .column_as(
                Expr::col(index_entry::Column::Member).count_distinct(),
                "members",
            )
            .column_as(Expr::col(index_entry::Column::LocalId).count(), "occ")
            .column_as(Expr::col(index_entry::Column::Mbid).min(), "mbid")
            .column_as(Expr::col(index_entry::Column::Title).min(), "title")
            .column_as(Expr::col(index_entry::Column::Artist).min(), "artist")
            .column_as(Expr::col(index_entry::Column::Year).min(), "year")
            .group_by(index_entry::Column::EntryKey)
            .having(
                Expr::col(index_entry::Column::Member)
                    .count_distinct()
                    .gt(1),
            )
            .order_by_desc(Expr::col(index_entry::Column::Member).count_distinct())
            .into_tuple::<(
                String,
                i64,
                i64,
                Option<String>,
                String,
                String,
                Option<i64>,
            )>()
            .all(&self.db)
            .await?;
        Ok(rows)
    }

    /// Détail des doublons inter-membres (limité à [`DUPLICATE_DETAIL_LIMIT`]),
    /// avec un label lisible : MBID si connu, sinon `titre | artiste | année`.
    pub async fn duplicate_groups(&self) -> Result<Vec<DuplicateGroup>> {
        let keys = self.duplicate_group_keys().await?;
        let mut out = Vec::new();
        for (entry_key, members, occ, mbid, title, artist, year) in
            keys.into_iter().take(DUPLICATE_DETAIL_LIMIT as usize)
        {
            let label = mbid.unwrap_or_else(|| {
                format!(
                    "{title} | {artist} | {}",
                    year.map(|y| y.to_string()).unwrap_or_else(|| "-".into())
                )
            });
            out.push(DuplicateGroup {
                entry_key,
                label,
                members,
                occurrences: occ,
            });
        }
        Ok(out)
    }

    /// Statistiques globales de l'index (issue #12 / C4).
    pub async fn index_stats(&self) -> Result<IndexStats> {
        let total_entries = self.count().await?;
        let total_albums = self
            .count_distinct_excluding_kind(index_entry::Column::Album, None, EntryKind::Artist)
            .await?;
        let total_artists = self
            .count_distinct(index_entry::Column::Artist, None)
            .await?;
        let with_mbid = self.count_with_mbid(None).await?;
        let groups = self
            .count_distinct(index_entry::Column::EntryKey, None)
            .await?;
        let weak_matches = self.count_status_global(MatchStatus::WeakMatch).await?;
        let duplicate_keys = self.duplicate_group_keys().await?;
        let duplicates = self.duplicate_groups().await?;
        let members = self.distinct_members().await?;
        let mut member_stats = Vec::with_capacity(members.len());
        for m in &members {
            member_stats.push(self.member_stats(m).await?);
        }
        let mbid_coverage_pct = if total_entries > 0 {
            with_mbid as f64 * 100.0 / total_entries as f64
        } else {
            0.0
        };
        Ok(IndexStats {
            total_entries,
            total_albums,
            total_artists,
            with_mbid,
            mbid_coverage_pct,
            groups,
            duplicate_groups: duplicate_keys.len() as i64,
            weak_matches,
            members: member_stats,
            duplicates,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::model::{IndexEntry, MatchStatus};
    use super::super::tests::{entry, in_memory_store};
    use super::*;
    use crate::domain::LocalId;

    async fn store_with_data() -> IndexStore {
        let store = in_memory_store().await.unwrap();
        // m1 : 3 entrées (1 avec MBID), m2 : 2 entrées dont 1 même MBID que m1
        // (doublon inter-membres) et 1 même titre/artiste/année que m1 (doublon
        // heuristique).
        let mut e1 = entry("m1", "so-1");
        e1.title = "Love Song".into();
        e1.artist = "Artiste A".into();
        e1.album = "Album Un".into();
        e1.year = Some(2020);
        let mut e2 = entry("m1", "so-2");
        e2.mbid = None;
        e2.title = "Song Sans Mbid".into();
        e2.artist = "Artiste A".into();
        e2.album = "Album Un".into();
        e2.year = Some(2020);
        e2.match_status = MatchStatus::Heuristic;
        let mut e3 = entry("m1", "so-3");
        e3.mbid = None;
        e3.title = "Solo".into();
        e3.artist = "Artiste B".into();
        e3.album = "Album Deux".into();
        let mut e4 = entry("m2", "so-1");
        e4.title = "Love Song".into();
        e4.artist = "Artiste A".into();
        e4.album = "Album Un".into();
        e4.year = Some(2020);
        let mut e5 = entry("m2", "so-2");
        e5.mbid = None;
        e5.title = "song sans mbid".into(); // même forme normalisée que e2
        e5.artist = "artiste a".into();
        e5.album = "Album Un".into();
        e5.year = Some(2020);
        e5.match_status = MatchStatus::Heuristic;
        store
            .upsert_batch(&[e1, e2, e3, e4, e5], "scan-test")
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn member_stats_compteurs_distincts_et_couverture_mbid() {
        let store = store_with_data().await;
        let m1 = store.member_stats(&MemberId("m1".into())).await.unwrap();
        assert_eq!(m1.entries, 3);
        assert_eq!(m1.albums, 2, "albums distincts");
        assert_eq!(m1.artists, 2, "artistes distincts");
        assert_eq!(m1.with_mbid, 1);
        assert!((m1.mbid_coverage_pct - 100.0 / 3.0).abs() < 1e-9);
        assert_eq!(m1.exact_mbid, 1);
        assert_eq!(m1.heuristic, 2);
        let m2 = store.member_stats(&MemberId("m2".into())).await.unwrap();
        assert_eq!(m2.entries, 2);
        assert_eq!(m2.with_mbid, 1);
    }

    #[tokio::test]
    async fn index_stats_globales_et_doublons_inter_membres() {
        let store = store_with_data().await;
        let stats = store.index_stats().await.unwrap();
        assert_eq!(stats.total_entries, 5);
        assert_eq!(stats.with_mbid, 2);
        assert!((stats.mbid_coverage_pct - 40.0).abs() < 1e-9);
        // Groupes : mbid:mbid-1 (e1+e4), heur:love song... non — e2/e5 même
        // clé heur, e3 seul => 3 groupes.
        assert_eq!(stats.groups, 3, "groupes entry_key distincts");
        // Doublons inter-membres : le groupe MBID (m1+m2) et le groupe
        // heuristique e2/e5 (m1+m2).
        assert_eq!(stats.duplicate_groups, 2);
        assert_eq!(stats.duplicates.len(), 2);
        let labels: Vec<&str> = stats.duplicates.iter().map(|d| d.label.as_str()).collect();
        assert!(labels.contains(&"mbid-1"), "{labels:?}");
        assert!(
            labels.contains(&"Song Sans Mbid | Artiste A | 2020"),
            "{labels:?}"
        );
        assert!(stats
            .duplicates
            .iter()
            .all(|d| d.members == 2 && d.occurrences == 2));
        // Membres triés.
        let names: Vec<&str> = stats.members.iter().map(|m| m.member.0.as_str()).collect();
        assert_eq!(names, vec!["m1", "m2"]);
    }

    #[tokio::test]
    async fn index_stats_vide() {
        let store = IndexStore::connect_memory().await.unwrap();
        store.migrate().await.unwrap();
        let stats = store.index_stats().await.unwrap();
        assert_eq!(stats.total_entries, 0);
        assert_eq!(stats.mbid_coverage_pct, 0.0);
        assert!(stats.members.is_empty());
        assert!(stats.duplicates.is_empty());
        // Membre sans aucune entrée : couverture MBID = 0.0 (pas de division par zéro).
        let m = store
            .member_stats(&MemberId("inconnu".into()))
            .await
            .unwrap();
        assert_eq!(m.entries, 0);
        assert_eq!(m.mbid_coverage_pct, 0.0);
        // Mapping des trois statuts vers leur forme en base.
        assert_eq!(
            store
                .count_status_global(MatchStatus::ExactMbid)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .count_status_global(MatchStatus::Heuristic)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .count_status_global(MatchStatus::WeakMatch)
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn distinct_members_ne_retourne_que_ceux_qui_ont_des_entrees() {
        let store = store_with_data().await;
        store
            .upsert(
                &IndexEntry {
                    local_id: LocalId("x".into()),
                    ..entry("m3", "y")
                },
                "scan-test",
            )
            .await
            .unwrap();
        let members = store.distinct_members().await.unwrap();
        assert_eq!(
            members,
            vec![
                MemberId("m1".into()),
                MemberId("m2".into()),
                MemberId("m3".into())
            ]
        );
    }
}
