//! m0003 — clés de réconciliation de l'index global (issue #10 / C2, ADR 0002
//! option 2).
//!
//! `index_entries` gagne :
//! - `entry_key TEXT NOT NULL` indexée : clé de regroupement interne
//!   (`mbid:<uuid>` ou `heur:<titre_norm>|<artiste_norm>|<année>`), pour le
//!   dédoublonnage inter-membres par `GROUP BY entry_key` à la lecture ;
//! - `score REAL NULL` : score du match heuristique dans [0, 1] (NULL si
//!   `exact_mbid`) ;
//! - `title_norm` / `artist_norm TEXT NOT NULL` : formes normalisées calculées
//!   côté Rust, avec un index composite `(title_norm, artist_norm, year)` pour
//!   le fallback heuristique titre/artiste/année.
//!
//! Stratégie identique à m0002 : **suppression et reconstruction** de
//! `index_entries` depuis l'entity à jour — l'index est un cache re-dérivable
//! par rescan (invariant §5), aucune donnée n'est à préserver. DDL généré
//! depuis les entities SeaORM, zéro SQL brut.

use sea_orm::sea_query::{Index, SqliteQueryBuilder, Table};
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
        // l'entity à jour (entry_key, score, colonnes normalisées) — un
        // rescan le réalimente.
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

        // Index composite du fallback heuristique (titre/artiste/année
        // normalisés, ADR 0002 option 2).
        let idx = Index::create()
            .name("idx_index_entries_heur")
            .table(entity::index_entry::Entity)
            .col(entity::index_entry::Column::TitleNorm)
            .col(entity::index_entry::Column::ArtistNorm)
            .col(entity::index_entry::Column::Year)
            .to_owned();
        db.execute_unprepared(&idx.build(SqliteQueryBuilder))
            .await?;

        Ok(())
    }

    async fn down(&self, _manager: &SchemaManager) -> Result<(), DbErr> {
        // Cache re-dérivable (invariant §5) : pas de down supporté.
        Err(DbErr::Custom(
            "down m0003 non supporté : supprimer subnet.db et relancer le scan".into(),
        ))
    }
}
