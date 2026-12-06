//! Stockage SQLite de l'index global (requêtes dynamiques, sans macros sqlx).

use sqlx::sqlite::SqliteRow;
use sqlx::{Row, SqlitePool};

use crate::domain::{ComposedId, LocalId, MemberId, MusicBrainzId};
use crate::error::{Error, Result};

use super::model::{IndexEntry, MatchStatus};

#[derive(Clone)]
pub struct IndexStore {
    pool: SqlitePool,
}

impl IndexStore {
    pub async fn connect(database_url: &str) -> Result<Self> {
        // WAL + synchronous=NORMAL : un commit ne fsync plus à chaque requête
        // (sinon ~1 s par INSERT sur disque lent → scan interminable).
        // busy_timeout : évite les SQLITE_BUSY avec la concurrence du scan.
        use std::str::FromStr;
        let options = sqlx::sqlite::SqliteConnectOptions::from_str(database_url)?
            .pragma("journal_mode", "WAL")
            .pragma("synchronous", "NORMAL")
            .pragma("busy_timeout", "5000");
        let pool = SqlitePool::connect_with(options).await?;
        Ok(Self { pool })
    }

    /// Store adossé à un pool existant (ex. SQLite en mémoire pour les tests).
    pub fn from_pool(pool: SqlitePool) -> Self {
        Self { pool }
    }

    pub async fn migrate(&self) -> Result<()> {
        // Best-effort pour les pools passés via `from_pool` (tests en mémoire) ;
        // `connect` pose déjà ces PRAGMA par connexion via SqliteConnectOptions.
        for pragma in [
            "PRAGMA journal_mode=WAL",
            "PRAGMA synchronous=NORMAL",
            "PRAGMA busy_timeout=5000",
        ] {
            let _ = sqlx::query(pragma).execute(&self.pool).await;
        }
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
        self.upsert_batch(std::slice::from_ref(e)).await
    }

    /// Upsert d'un lot d'entrées dans **une seule transaction** (un commit
    /// pour tout le lot) : indispensable pour la perf du scan (~10k+ entrées).
    pub async fn upsert_batch(&self, entries: &[IndexEntry]) -> Result<()> {
        // Invariant (docs/ai/invariants.md §1) : la provenance stockée en base
        // respecte le schéma d'encodage — un segment invalide (vide, avec '.'
        // ou un espace) est rejeté, jamais écrit.
        for e in entries {
            e.composed_id().validate().map_err(|err| {
                Error::Config(format!("id composé non stockable en base : {err}"))
            })?;
        }
        let mut tx = self.pool.begin().await?;
        for e in entries {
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
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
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

    /// Supprime toutes les entrées d'un membre (rescan complet : l'index est
    /// un cache, pas une source de vérité — invariant §5). Retourne le nombre
    /// de lignes supprimées. Appelé aussi quand un membre quitte le cluster,
    /// pour ne pas laisser d'entrées orphelines persistantes.
    pub async fn delete_member(&self, member: &MemberId) -> Result<u64> {
        let res = sqlx::query("DELETE FROM index_entries WHERE member = ?")
            .bind(member.to_string())
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected())
    }

    /// Nombre total d'entrées de l'index.
    pub async fn count(&self) -> Result<i64> {
        let row = sqlx::query("SELECT COUNT(*) AS n FROM index_entries")
            .fetch_one(&self.pool)
            .await?;
        Ok(row.get::<i64, _>("n"))
    }

    /// Nombre d'entrées d'un membre par statut de match (ex. mode dégradé).
    pub async fn count_by_status(&self, member: &MemberId, status: MatchStatus) -> Result<i64> {
        let row = sqlx::query(
            "SELECT COUNT(*) AS n FROM index_entries WHERE member = ? AND match_status = ?",
        )
        .bind(member.to_string())
        .bind(match_status_str(status))
        .fetch_one(&self.pool)
        .await?;
        Ok(row.get::<i64, _>("n"))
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
        mbid: row.get::<Option<String>, _>("mbid").map(MusicBrainzId),
        member: MemberId(row.get("member")),
        local_id: LocalId(row.get("local_id")),
        title: row.get("title"),
        artist: row.get("artist"),
        album: row.get("album"),
        year: row.get("year"),
        match_status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::SqlitePoolOptions;

    /// Store en mémoire : une seule connexion, sinon chaque connexion
    /// `sqlite::memory:` aurait sa propre base.
    async fn in_memory_store() -> Result<IndexStore> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await?;
        let store = IndexStore::from_pool(pool);
        store.migrate().await?;
        Ok(store)
    }

    fn entry(member: &str, local: &str) -> IndexEntry {
        IndexEntry {
            mbid: Some(MusicBrainzId("mbid-1".into())),
            member: MemberId(member.into()),
            local_id: LocalId(local.into()),
            title: "Titre".into(),
            artist: "Artiste".into(),
            album: "Album".into(),
            year: Some(2026),
            match_status: MatchStatus::ExactMbid,
        }
    }

    /// Critère issue #3 : round-trip id local <-> id composé, avec provenance
    /// vérifiable en base (member/local_id stockés séparément, retrouvés via
    /// l'id composé re-parsé depuis sa forme textuelle).
    #[tokio::test]
    async fn round_trip_composed_id_via_base() {
        let store = in_memory_store().await.expect("store en mémoire");
        let e = entry("navidrome1", "tr-42");
        store.upsert(&e).await.expect("upsert");

        // Forme textuelle sortante -> re-parse -> lookup en base.
        let composed = e.composed_id();
        let parsed: ComposedId = composed.to_string().parse().expect("parse valide");
        assert_eq!(parsed, composed);

        let found = store.find_by_composed(&parsed).await.expect("lookup");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].member, MemberId("navidrome1".into()));
        assert_eq!(found[0].local_id, LocalId("tr-42".into()));
        assert_eq!(found[0].composed_id(), parsed);
    }

    /// Lot de 500 entrées écrit en une transaction ; un segment invalide
    /// dans le lot rejette tout le lot (rien n'est écrit).
    #[tokio::test]
    async fn upsert_batch_ecrit_le_lot_et_rejette_si_invalide() {
        let store = in_memory_store().await.expect("store en mémoire");
        let entries: Vec<IndexEntry> = (0..500)
            .map(|i| IndexEntry {
                local_id: LocalId(format!("so-{i}")),
                ..entry("navidrome1", "x")
            })
            .collect();
        store.upsert_batch(&entries).await.expect("batch");
        assert_eq!(store.count().await.unwrap(), 500);

        // Un lot contenant un segment invalide est rejeté intégralement.
        let mut bad = entries.clone();
        bad.push(IndexEntry {
            local_id: LocalId("so.bad".into()),
            ..entry("navidrome1", "x")
        });
        assert!(store.upsert_batch(&bad).await.is_err());
        assert_eq!(store.count().await.unwrap(), 500, "lot invalide non écrit");
    }

    /// Bench manuel (pas un assert de temps) : 2000 entrées par lots de 100
    /// dans une vraie base fichier (WAL) — à lancer avec
    /// `cargo test --lib bench -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "bench manuel"]
    async fn bench_upsert_batch_2000() {
        let path = std::env::temp_dir().join(format!("subnet-bench-{}.db", std::process::id()));
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let store = IndexStore::connect(&url).await.unwrap();
        store.migrate().await.unwrap();
        let entries: Vec<IndexEntry> = (0..2000)
            .map(|i| IndexEntry {
                local_id: LocalId(format!("so-{i}")),
                ..entry("nas", "x")
            })
            .collect();
        let start = std::time::Instant::now();
        for chunk in entries.chunks(100) {
            store.upsert_batch(chunk).await.unwrap();
        }
        let elapsed = start.elapsed();
        println!("2000 entrées (20 lots de 100) en {elapsed:?}");
        assert_eq!(store.count().await.unwrap(), 2000);
        let _ = std::fs::remove_file(&path);
    }

    /// Un segment hors schéma (ici '.' dans l'id local) n'est jamais écrit.
    #[tokio::test]
    async fn upsert_rejette_un_segment_invalide() {
        let store = in_memory_store().await.expect("store en mémoire");
        let bad = entry("navidrome1", "tr.42");
        let err = store
            .upsert(&bad)
            .await
            .expect_err("segment invalide rejeté");
        assert!(matches!(err, Error::Config(_)));
        // Rien n'a été écrit.
        let all = store.search("", 100).await.expect("search vide autorisée");
        assert!(all.is_empty());
    }
}
