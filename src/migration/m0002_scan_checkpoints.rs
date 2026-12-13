//! m0002 — checkpoints de scan incrémental (issue #9 / C1, ADR 0002 option 2).
//!
//! - `index_entries` gagne une colonne `scan_id` (génération du scan ayant
//!   écrit la ligne) pour permettre la **purge par génération** en fin de scan
//!   complet (`DELETE … WHERE member = ? AND scan_id <> ?`), dans la même
//!   transaction que le marquage `complete` de `member_scans`.
//! - nouvelle table `member_scans` (une ligne par membre) : `scan_id`, `status`
//!   (`running`/`complete`/`failed`), `offset` (checkpoint de pagination),
//!   `started_at`/`finished_at`, `entries`.
//!
//! Stratégie de migration : **suppression et reconstruction** de `index_entries`
//! (et non `ALTER TABLE … ADD COLUMN`) — l'index est un cache re-dérivable par
//! rescan (invariant §5, ADR 0002 « NOUVEAU : stratégie suppression/reconstruction »),
//! aucune donnée n'est à préserver. DDL généré depuis les entities SeaORM.

use sea_orm::sea_query::{SqliteQueryBuilder, Table};
use sea_orm::{DbBackend, Schema};
use sea_orm_migration::prelude::*;

use crate::index::store::entity;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let db = manager.get_connection();
        let schema = Schema::new(DbBackend::Sqlite);

        // L'index est un cache : on le supprime et on le reconstruit depuis
        // l'entity à jour (avec `scan_id`) — un rescan le réalimente.
        let drop = Table::drop()
            .table(entity::index_entry::Entity)
            .if_exists()
            .to_owned();
        db.execute_unprepared(&drop.build(SqliteQueryBuilder))
            .await?;

        let stmt = schema
            .create_table_from_entity(entity::index_entry::Entity)
            .to_owned();
        db.execute_unprepared(&stmt.build(SqliteQueryBuilder))
            .await?;

        // Index de recherche par MBID (réconciliation inter-membres).
        let idx = sea_orm::sea_query::Index::create()
            .name("idx_index_entries_mbid")
            .table(entity::index_entry::Entity)
            .col(entity::index_entry::Column::Mbid)
            .to_owned();
        db.execute_unprepared(&idx.build(SqliteQueryBuilder))
            .await?;

        // État du dernier scan par membre (checkpoint de reprise).
        let stmt = schema
            .create_table_from_entity(entity::member_scan::Entity)
            .if_not_exists()
            .to_owned();
        db.execute_unprepared(&stmt.build(SqliteQueryBuilder))
            .await?;

        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // L'index est un cache re-dérivable (invariant §5) : comme m0001,
        // pas de down supporté — supprimer subnet.db et relancer le scan.
        Err(DbErr::Custom(
            "down m0002 non supporté : supprimer subnet.db et relancer le scan".into(),
        ))
    }
}
