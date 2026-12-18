//! m0007 — index `(member, parent_local_id)` : les enfants d'un album ou d'un
//! artiste se lisent sans parcourir toutes les entrées du membre. Les données
//! sont conservées.

use sea_orm_migration::prelude::*;

use crate::index::store::entity::index_entry;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .create_index(
                Index::create()
                    .if_not_exists()
                    .name("idx_index_entries_parent")
                    .table(index_entry::Entity)
                    .col(index_entry::Column::Member)
                    .col(index_entry::Column::ParentLocalId)
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .drop_index(
                Index::drop()
                    .name("idx_index_entries_parent")
                    .table(index_entry::Entity)
                    .to_owned(),
            )
            .await
    }
}
