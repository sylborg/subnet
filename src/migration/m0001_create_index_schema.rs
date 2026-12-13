//! m0001 — création du schéma de l'index global et des profils membres.
//!
//! DDL **généré depuis les entities SeaORM** (`crate::index::store::entity`),
//! zéro SQL brut. `IF NOT EXISTS` est conservé ici par compatibilité : les
//! bases existantes ont été créées par l'ancien DDL idempotent, et l'index
//! est un cache re-dérivable (invariant §5), aucune donnée n'est à préserver.
//! À partir de cette migration, `seaql_migrations` trace le schéma : toute
//! évolution se fait par une nouvelle migration ordonnée (ADR 0004, option 3b).

use sea_orm::sea_query::{Index, SqliteQueryBuilder};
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

        let stmt = schema
            .create_table_from_entity(entity::index_entry::Entity)
            .if_not_exists()
            .to_owned();
        db.execute_unprepared(&stmt.build(SqliteQueryBuilder))
            .await?;

        let stmt = schema
            .create_table_from_entity(entity::member_profile::Entity)
            .if_not_exists()
            .to_owned();
        db.execute_unprepared(&stmt.build(SqliteQueryBuilder))
            .await?;

        // Index de recherche par MBID (réconciliation inter-membres).
        let idx = Index::create()
            .if_not_exists()
            .name("idx_index_entries_mbid")
            .table(entity::index_entry::Entity)
            .col(entity::index_entry::Column::Mbid)
            .to_owned();
        db.execute_unprepared(&idx.build(SqliteQueryBuilder))
            .await?;

        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // L'index est un cache re-dérivable (invariant §5) : le down se
        // contente de supprimer les tables ; un rescan les réalimente.
        Err(DbErr::Custom(
            "down m0001 non supporté : supprimer subnet.db et relancer le scan".into(),
        ))
    }
}
