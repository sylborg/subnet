//! m0006 — `kind` entre dans la clé primaire de `index_entries`.
//!
//! Des serveurs Subsonic numérotent artistes, albums et morceaux séparément :
//! avec la clé `(member, local_id)`, un morceau écrasait l'album de même
//! numéro. Même reconstruction que m0005 (index et checkpoints effacés, le
//! scan suivant les réalimente).

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        super::m0005_media_info::Migration.up(manager).await
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "down m0006 non supporté : supprimer subnet.db et relancer le scan".into(),
        ))
    }
}
