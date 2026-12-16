//! m0005 — métadonnées d'affichage et de tri dans l'index global.
//!
//! `index_entries` gagne `track`, `disc`, `duration` (morceaux : ordre dans
//! l'album et durée) et `created` (albums : date d'ajout, tri `newest` de
//! `getAlbumList2`). Sans eux, `getAlbum` triait les morceaux par id local
//! (ordre arbitraire chez Navidrome) et les clients n'affichaient ni numéro
//! de piste ni durée.
//!
//! Même stratégie que m0004 : reconstruction de la table depuis l'entity
//! (l'index est un cache, invariant §5) ; le scan suivant la réalimente.
//! Les checkpoints `member_scans` sont aussi effacés : un scan resté
//! `running` reprendrait sinon à son `offset` sur une table vide, et les
//! pages déjà lues manqueraient jusqu'au scan complet suivant.

use sea_orm::sea_query::SqliteQueryBuilder;
use sea_orm_migration::prelude::*;

use super::m0004_entry_kind::rebuild_index_entries;
use crate::index::store::entity;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        rebuild_index_entries(manager).await?;
        let reset = Query::delete()
            .from_table(entity::member_scan::Entity)
            .to_owned();
        manager
            .get_connection()
            .execute_unprepared(&reset.build(SqliteQueryBuilder).0)
            .await?;
        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        Err(DbErr::Custom(
            "down m0005 non supporté : supprimer subnet.db et relancer le scan".into(),
        ))
    }
}
