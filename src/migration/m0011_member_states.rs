//! m0011 — table `member_states` (ADR 0009). Les données sont conservées.

use sea_orm::{DbBackend, Schema};
use sea_orm_migration::prelude::*;

use crate::index::store::entity::member_state;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let mut table =
            Schema::new(DbBackend::Sqlite).create_table_from_entity(member_state::Entity);
        manager.create_table(table.if_not_exists().to_owned()).await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_table(Table::drop().table(member_state::Entity).to_owned())
            .await
    }
}
