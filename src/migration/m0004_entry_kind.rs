//! m0004 — type d'entité et parent local dans l'index global (issue #14 / D2,
//! ADR 0002 option 2).
//!
//! `index_entries` gagne :
//! - `kind TEXT NOT NULL` : `artist | album | track` — l'index porte désormais
//!   les entités navigables, la facade sert le browse (`getArtists`,
//!   `getAlbumList*`, `getArtist`, `getAlbum`) depuis l'index seul
//!   (architecture §2.1, ADR 0003 option 1) ;
//! - `parent_local_id TEXT NULL` : parent sur le **même membre** (artiste d'un
//!   album, album d'un morceau) — navigation artiste → albums → morceaux.
//!
//! Stratégie identique à m0002/m0003 : **suppression et reconstruction** de
//! `index_entries` depuis l'entity à jour — l'index est un cache re-dérivable
//! par rescan (invariant §5), aucune donnée n'est à préserver. L'index
//! composite du fallback heuristique gagne `kind` en tête (ADR 0002 :
//! `(kind, title_norm, artist_norm, year)`). DDL généré depuis les entities
//! SeaORM, zéro SQL brut.

use sea_orm::sea_query::{Index, SqliteQueryBuilder, Table};
use sea_orm::{DbBackend, Schema};
use sea_orm_migration::prelude::*;

use crate::index::store::entity;

#[derive(DeriveMigrationName)]
pub struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        rebuild_index_entries(manager).await
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // Cache re-dérivable (invariant §5) : pas de down supporté.
        Err(DbErr::Custom(
            "down m0004 non supporté : supprimer subnet.db et relancer le scan".into(),
        ))
    }
}

/// Supprime et reconstruit `index_entries` (et ses index) depuis l'entity à
/// jour. Réutilisé par les migrations suivantes qui modifient la table : un
/// `ALTER TABLE ADD COLUMN` échouerait sur une base neuve, déjà créée par
/// cette migration avec les colonnes de l'entity courante.
pub(super) async fn rebuild_index_entries(manager: &SchemaManager<'_>) -> Result<(), DbErr> {
    let db = manager.get_connection();
    let schema = Schema::new(DbBackend::Sqlite);

    // L'index est un cache : on le supprime et on le reconstruit depuis
    // l'entity à jour (kind, parent_local_id) — un rescan le réalimente.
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
    let idx = Index::create()
        .name("idx_index_entries_mbid")
        .table(entity::index_entry::Entity)
        .col(entity::index_entry::Column::Mbid)
        .to_owned();
    db.execute_unprepared(&idx.build(SqliteQueryBuilder))
        .await?;

    // Index de la clé de regroupement : dédoublonnage par entry_key.
    let idx = Index::create()
        .name("idx_index_entries_entry_key")
        .table(entity::index_entry::Entity)
        .col(entity::index_entry::Column::EntryKey)
        .to_owned();
    db.execute_unprepared(&idx.build(SqliteQueryBuilder))
        .await?;

    // Index composite du fallback heuristique, par type d'entité
    // (ADR 0002 : `(kind, title_norm, artist_norm, year)`).
    let idx = Index::create()
        .name("idx_index_entries_heur")
        .table(entity::index_entry::Entity)
        .col(entity::index_entry::Column::Kind)
        .col(entity::index_entry::Column::TitleNorm)
        .col(entity::index_entry::Column::ArtistNorm)
        .col(entity::index_entry::Column::Year)
        .to_owned();
    db.execute_unprepared(&idx.build(SqliteQueryBuilder))
        .await?;

    Ok(())
}
