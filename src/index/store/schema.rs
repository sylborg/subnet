//! Migration du schéma SQLite : le DDL est **généré depuis les entities
//! SeaORM** ([`super::entity`]) — plus de `CREATE TABLE` écrit à la main.
//! Idempotent (`IF NOT EXISTS`) : appelable à chaque démarrage.

use sea_orm::sea_query::{Index, SqliteQueryBuilder};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, Schema};

use super::entity;
use crate::error::Result;

/// Applique le schéma sur la connexion (tables + index MBID).
pub(super) async fn migrate(db: &DatabaseConnection) -> Result<()> {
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
