//! m0012 — `coverArt` des membres dans l'index global. Les lignes existantes
//! le reçoivent au scan suivant.

use sea_orm_migration::prelude::*;

use crate::index::store::entity::index_entry;

#[derive(DeriveMigrationName)]
pub struct Migration;

const TABLE: &str = "index_entries";
const COLUMN: &str = "cover_art";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        // Base neuve : les reconstructions antérieures partent de l'entity
        // courante, la colonne existe déjà.
        if manager.has_column(TABLE, COLUMN).await? {
            return Ok(());
        }
        let table = Table::alter()
            .table(index_entry::Entity)
            .add_column(ColumnDef::new(index_entry::Column::CoverArt).text())
            .to_owned();
        manager.alter_table(table).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let table = Table::alter()
            .table(index_entry::Entity)
            .drop_column(index_entry::Column::CoverArt)
            .to_owned();
        manager.alter_table(table).await
    }
}
