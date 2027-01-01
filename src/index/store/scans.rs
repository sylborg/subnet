//! Table `member_scans` (état du dernier scan par membre, issue #9 / C1,
//! ADR 0002 option 2) : requêtes par **query builder SeaORM typé** +
//! conversions entity ↔ [`MemberScan`].
//!
//! Règles (ADR 0002) :
//! - **un seul scan à la fois par membre** (verrou côté Rust dans le
//!   [`Scanner`](crate::index::scan::Scanner)) ;
//! - le checkpoint (`offset`) n'est persisté **qu'après** que la page a été
//!   entièrement écrite avec le `scan_id` courant : à la reprise d'un scan
//!   `running`, tout ce qui est `< offset` appartient déjà à ce `scan_id` ;
//! - la purge par génération (`index_entries.scan_id <> courant`) n'a lieu
//!   **qu'en fin de scan complet**, dans la même transaction que le marquage
//!   `complete` ([`IndexStore::complete_scan_tx`]) : un scan interrompu ou en
//!   échec ne supprime jamais rien (invariant §5, l'index est un cache).

use sea_orm::sea_query::Expr;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseTransaction, EntityTrait, QueryFilter,
    TransactionTrait,
};

use crate::domain::MemberId;
use crate::error::{Error, Result};

use super::super::model::{MemberScan, ScanStatus};
use super::entity::member_scan;
use super::IndexStore;

/// Sérialisation du statut de scan en base.
fn scan_status_str(s: ScanStatus) -> &'static str {
    match s {
        ScanStatus::Running => "running",
        ScanStatus::Complete => "complete",
        ScanStatus::Failed => "failed",
    }
}

/// Entity → domaine. **Lecture stricte** (comme `match_status`, issue #55) :
/// un statut inconnu en base est une donnée corrompue — erreur tracée et
/// propagée, jamais un statut par défaut.
fn scan_from_model(m: member_scan::Model) -> Result<MemberScan> {
    let status = match m.status.as_str() {
        "running" => ScanStatus::Running,
        "complete" => ScanStatus::Complete,
        "failed" => ScanStatus::Failed,
        other => {
            tracing::error!(
                member = %m.member,
                status = %other,
                "scan status inconnu en base (donnée corrompue)"
            );
            return Err(Error::Store(sea_orm::DbErr::Custom(format!(
                "scan status inconnu en base : {other}"
            ))));
        }
    };
    Ok(MemberScan {
        member: MemberId(m.member),
        scan_id: m.scan_id,
        status,
        offset: m.offset,
        started_at: m.started_at,
        finished_at: m.finished_at,
        entries: m.entries,
    })
}

fn now_unix() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// Supprime la ligne de scan d'un membre (dans une transaction appelante).
pub(crate) async fn delete_scan_raw(db: &DatabaseTransaction, member: &MemberId) -> Result<()> {
    member_scan::Entity::delete_many()
        .filter(member_scan::Column::Member.eq(member.to_string()))
        .exec(db)
        .await?;
    Ok(())
}

/// Supprime les lignes de scan des membres absents de `keep` (dans une
/// transaction appelante).
pub(crate) async fn delete_scans_not_in_raw(
    db: &DatabaseTransaction,
    keep: &[MemberId],
) -> Result<()> {
    if keep.is_empty() {
        member_scan::Entity::delete_many().exec(db).await?;
    } else {
        let keep: Vec<String> = keep.iter().map(|m| m.to_string()).collect();
        member_scan::Entity::delete_many()
            .filter(member_scan::Column::Member.is_not_in(keep))
            .exec(db)
            .await?;
    }
    Ok(())
}

impl IndexStore {
    /// État du dernier scan d'un membre, s'il y en a un.
    pub async fn get_scan(&self, member: &MemberId) -> Result<Option<MemberScan>> {
        let row = member_scan::Entity::find()
            .filter(member_scan::Column::Member.eq(member.to_string()))
            .one(&self.db)
            .await?;
        row.map(scan_from_model).transpose()
    }

    /// Toutes les lignes de scan (observabilité, ex. rapport CLI `subnet scan`).
    pub async fn all_scans(&self) -> Result<Vec<MemberScan>> {
        let rows = member_scan::Entity::find().all(&self.db).await?;
        rows.into_iter().map(scan_from_model).collect()
    }

    /// Démarre un nouveau scan (`scan_id` neuf) : la ligne du membre est
    /// remplacée (une ligne par membre), statut `running`, checkpoint à 0.
    pub async fn start_scan(&self, member: &MemberId, scan_id: &str) -> Result<()> {
        let _turn = self.write_turn().await;
        let txn = self.db.begin().await?;
        delete_scan_raw(&txn, member).await?;
        member_scan::ActiveModel {
            member: Set(member.to_string()),
            scan_id: Set(scan_id.to_string()),
            status: Set(scan_status_str(ScanStatus::Running).to_string()),
            offset: Set(0),
            started_at: Set(now_unix()),
            finished_at: Set(None),
            entries: Set(0),
        }
        .insert(&txn)
        .await?;
        txn.commit().await?;
        Ok(())
    }

    /// Persiste le checkpoint d'un scan `running` : `offset` = prochaine page
    /// à lire, `entries` = entrées écrites avec ce `scan_id`. Ne touche la ligne
    /// que si le `scan_id` correspond encore (sinon le scan a été remplacé :
    /// on ne doit pas écraser le nouveau scan).
    pub async fn update_scan_checkpoint(
        &self,
        member: &MemberId,
        scan_id: &str,
        offset: i64,
        entries: i64,
    ) -> Result<()> {
        let _turn = self.write_turn().await;
        let res = member_scan::Entity::update_many()
            .col_expr(member_scan::Column::Offset, Expr::value(offset))
            .col_expr(member_scan::Column::Entries, Expr::value(entries))
            .filter(member_scan::Column::Member.eq(member.to_string()))
            .filter(member_scan::Column::ScanId.eq(scan_id))
            .exec(&self.db)
            .await?;
        if res.rows_affected == 0 {
            tracing::warn!(
                member = %member,
                scan_id,
                "checkpoint ignoré : le scan a été remplacé entre-temps"
            );
        }
        Ok(())
    }

    /// Marque un scan en échec définitif (`failed`) : **aucune purge** des
    /// entrées, l'index reste un cache périmé mais cohérent (invariant §5).
    pub async fn mark_scan_failed(&self, member: &MemberId, scan_id: &str) -> Result<()> {
        let _turn = self.write_turn().await;
        member_scan::Entity::update_many()
            .col_expr(
                member_scan::Column::Status,
                Expr::value(scan_status_str(ScanStatus::Failed)),
            )
            .col_expr(member_scan::Column::FinishedAt, Expr::value(now_unix()))
            .filter(member_scan::Column::Member.eq(member.to_string()))
            .filter(member_scan::Column::ScanId.eq(scan_id))
            .exec(&self.db)
            .await?;
        Ok(())
    }

    /// Termine un scan avec succès, **transactionnellement** : purge par
    /// génération des entrées du membre non revues par ce `scan_id` +
    /// marquage `complete` dans la même transaction (ADR 0002). Si l'une des
    /// deux étapes échoue, rien n'est validé : l'index reste cohérent.
    /// Retourne le nombre d'entrées purgées (suppressions côté membre).
    pub async fn complete_scan_tx(
        &self,
        member: &MemberId,
        scan_id: &str,
        entries: i64,
    ) -> Result<u64> {
        let _turn = self.write_turn().await;
        let txn = self.db.begin().await?;
        // Purge par génération (dans la transaction).
        let res = super::entries::purge_stale_entries_raw(&txn, member, scan_id).await?;
        member_scan::Entity::update_many()
            .col_expr(
                member_scan::Column::Status,
                Expr::value(scan_status_str(ScanStatus::Complete)),
            )
            .col_expr(member_scan::Column::FinishedAt, Expr::value(now_unix()))
            .col_expr(member_scan::Column::Entries, Expr::value(entries))
            .filter(member_scan::Column::Member.eq(member.to_string()))
            .filter(member_scan::Column::ScanId.eq(scan_id))
            .exec(&txn)
            .await?;
        txn.commit().await?;
        Ok(res)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::in_memory_store;
    use super::*;

    /// Round-trip du cycle de vie d'un scan : start → checkpoint → complete,
    /// avec lecture stricte du statut.
    #[tokio::test]
    async fn cycle_de_vie_scan_et_checkpoint() {
        let store = in_memory_store().await.expect("store mémoire");
        let m = MemberId("nas".into());
        assert!(store.get_scan(&m).await.unwrap().is_none());

        store.start_scan(&m, "scan-aaa").await.unwrap();
        let s = store.get_scan(&m).await.unwrap().expect("scan présent");
        assert_eq!(s.status, ScanStatus::Running);
        assert_eq!(s.scan_id, "scan-aaa");
        assert_eq!(s.offset, 0);

        store
            .update_scan_checkpoint(&m, "scan-aaa", 500, 4321)
            .await
            .unwrap();
        let s = store.get_scan(&m).await.unwrap().unwrap();
        assert_eq!(s.offset, 500);
        assert_eq!(s.entries, 4321);
        assert_eq!(s.status, ScanStatus::Running);

        // Un checkpoint avec un mauvais scan_id ne touche pas la ligne.
        store
            .update_scan_checkpoint(&m, "scan-zzz", 999, 1)
            .await
            .unwrap();
        let s = store.get_scan(&m).await.unwrap().unwrap();
        assert_eq!(s.offset, 500, "checkpoint d'un autre scan_id ignoré");

        let purged = store.complete_scan_tx(&m, "scan-aaa", 5000).await.unwrap();
        assert_eq!(purged, 0, "aucune entrée en base");
        let s = store.get_scan(&m).await.unwrap().unwrap();
        assert_eq!(s.status, ScanStatus::Complete);
        assert_eq!(s.entries, 5000);
        assert!(s.finished_at.is_some());

        // Échec : statut failed, finished_at posé.
        store.start_scan(&m, "scan-bbb").await.unwrap();
        store.mark_scan_failed(&m, "scan-bbb").await.unwrap();
        let s = store.get_scan(&m).await.unwrap().unwrap();
        assert_eq!(s.status, ScanStatus::Failed);
        assert_eq!(s.scan_id, "scan-bbb");
    }

    /// Lecture stricte : un statut inconnu en base est une erreur tracée,
    /// jamais un statut par défaut (comme match_status, issue #55 / C8).
    #[tokio::test]
    async fn scan_status_inconnu_en_base_est_une_erreur() {
        use sea_orm::{ActiveModelTrait, Set};
        let store = in_memory_store().await.expect("store mémoire");
        member_scan::ActiveModel {
            member: Set("nas".into()),
            scan_id: Set("s1".into()),
            status: Set("bogus".into()),
            offset: Set(0),
            started_at: Set(1),
            finished_at: Set(None),
            entries: Set(0),
        }
        .insert(&store.db)
        .await
        .expect("insert ligne corrompue");
        let err = store
            .get_scan(&MemberId("nas".into()))
            .await
            .expect_err("statut inconnu = erreur");
        assert!(matches!(err, Error::Store(_)));
    }
}
