//! m0009 — index plein texte FTS5 (trigrammes) sur titre, artiste et album
//! (ADR 0006). **SQL brut** : SeaORM ne sait pas décrire une table virtuelle
//! ni des déclencheurs.
//!
//! Table à contenu externe : elle ne stocke que l'index, désigne les lignes de
//! `index_entries` par leur `rowid` et suit leurs écritures par déclencheurs.
//! `VACUUM` renumérote ces `rowid` : le faire suivre d'un `rebuild`.

use sea_orm_migration::prelude::*;

#[derive(DeriveMigrationName)]
pub struct Migration;

const UP: &str = "
CREATE VIRTUAL TABLE index_fts USING fts5(
    title, artist, album, content='index_entries', tokenize='trigram'
);
CREATE TRIGGER index_fts_insert AFTER INSERT ON index_entries BEGIN
    INSERT INTO index_fts(rowid, title, artist, album)
    VALUES (new.rowid, new.title, new.artist, new.album);
END;
CREATE TRIGGER index_fts_delete AFTER DELETE ON index_entries BEGIN
    INSERT INTO index_fts(index_fts, rowid, title, artist, album)
    VALUES ('delete', old.rowid, old.title, old.artist, old.album);
END;
-- Un rescan réécrit toutes les colonnes : ne réindexer que les textes changés.
CREATE TRIGGER index_fts_update AFTER UPDATE OF title, artist, album ON index_entries
WHEN old.title IS NOT new.title OR old.artist IS NOT new.artist OR old.album IS NOT new.album
BEGIN
    INSERT INTO index_fts(index_fts, rowid, title, artist, album)
    VALUES ('delete', old.rowid, old.title, old.artist, old.album);
    INSERT INTO index_fts(rowid, title, artist, album)
    VALUES (new.rowid, new.title, new.artist, new.album);
END;
INSERT INTO index_fts(index_fts) VALUES ('rebuild');
";

const DOWN: &str = "
DROP TRIGGER index_fts_insert;
DROP TRIGGER index_fts_delete;
DROP TRIGGER index_fts_update;
DROP TABLE index_fts;
";

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(UP).await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager.get_connection().execute_unprepared(DOWN).await?;
        Ok(())
    }
}
