//! Stockage SQLite de l'index global (requêtes dynamiques, sans macros sqlx).

use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqlitePool};

use crate::domain::{ComposedId, LocalId, MemberId, MusicBrainzId};
use crate::error::Result;

use super::model::{IndexEntry, MatchStatus};

#[derive(Clone)]
pub struct IndexStore {
    pool: SqlitePool,
}

impl IndexStore {
    pub async fn connect(database_url: &str) -> Result<Self> {
        let pool = SqlitePool::connect(database_url).await?;
        Ok(Self { pool })
    }

    pub async fn migrate(&self) -> Result<()> {
        sqlx::query(
            r#"CREATE TABLE IF NOT EXISTS index_entries (
                mbid TEXT,
                member TEXT NOT NULL,
                local_id TEXT NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                album TEXT NOT NULL,
                year INTEGER,
                match_status TEXT NOT NULL,
                PRIMARY KEY (member, local_id)
            )"#,
        )
        .execute(&self.pool)
        .await?;
        sqlx::query("CREATE INDEX IF NOT EXISTS idx_index_entries_mbid ON index_entries(mbid)")
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn upsert(&self, e: &IndexEntry) -> Result<()> {
        sqlx::query(
            r#"INSERT OR REPLACE INTO index_entries
               (mbid, member, local_id, title, artist, album, year, match_status)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?)"#,
        )
        .bind(e.mbid.as_ref().map(|m| m.to_string()))
        .bind(e.member.to_string())
        .bind(e.local_id.to_string())
        .bind(&e.title)
        .bind(&e.artist)
        .bind(&e.album)
        .bind(e.year)
        .bind(match_status_str(e.match_status))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Toutes les occurrences d'un MBID sur le cluster.
    pub async fn find_by_mbid(&self, mbid: &MusicBrainzId) -> Result<Vec<IndexEntry>> {
        let rows = sqlx::query(
            r#"SELECT mbid, member, local_id, title, artist, album, year, match_status
               FROM index_entries WHERE mbid = ?"#,
        )
        .bind(mbid.to_string())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(row_to_entry).collect())
    }

    /// Occurrence exacte d'un ID composé.
    pub async fn find_by_composed(&self, id: &ComposedId) -> Result<Vec<IndexEntry>> {
        let rows = sqlx::query(
            r#"SELECT mbid, member, local_id, title, artist, album, year, match_status
               FROM index_entries WHERE member = ? AND local_id = ?"#,
        )
        .bind(id.member.to_string())
        .bind(id.local.to_string())
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(row_to_entry).collect())
    }

    /// Recherche plein texte simple sur titre/artiste/album.
    pub async fn search(&self, query: &str, limit: i64) -> Result<Vec<IndexEntry>> {
        let like = format!("%{query}%");
        let rows = sqlx::query(
            r#"SELECT mbid, member, local_id, title, artist, album, year, match_status
               FROM index_entries
               WHERE title LIKE ? OR artist LIKE ? OR album LIKE ?
               ORDER BY artist, album, title
               LIMIT ?"#,
        )
        .bind(&like)
        .bind(&like)
        .bind(&like)
        .bind(limit)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.iter().map(row_to_entry).collect())
    }
}

fn match_status_str(s: MatchStatus) -> &'static str {
    match s {
        MatchStatus::ExactMbid => "exact_mbid",
        MatchStatus::Heuristic => "heuristic",
        MatchStatus::WeakMatch => "weak_match",
    }
}

fn row_to_entry(row: &SqliteRow) -> IndexEntry {
    let match_status = match row.get::<String, _>("match_status").as_str() {
        "exact_mbid" => MatchStatus::ExactMbid,
        "heuristic" => MatchStatus::Heuristic,
        _ => MatchStatus::WeakMatch,
    };
    IndexEntry {
        mbid: row
            .get::<Option<String>, _>("mbid")
            .map(MusicBrainzId),
        member: MemberId(row.get("member")),
        local_id: LocalId(row.get("local_id")),
        title: row.get("title"),
        artist: row.get("artist"),
        album: row.get("album"),
        year: row.get("year"),
        match_status,
    }
}
