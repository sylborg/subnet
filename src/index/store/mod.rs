//! Stockage SQLite de l'index global et des profils de membres — via **SeaORM**
//! (ORM async bâti sur sqlx/sqlite) : entities typées dans [`entity`],
//! requêtes par query builder typé, **aucun SQL brut** et aucune base requise
//! au build (contrairement aux macros `query!` de sqlx).
//!
//! - [`entries`] : table `index_entries` (index global, pivot MBID) ;
//! - [`profiles`] : table `member_profiles` (profils de capacités, issue #6).
//!
//! Le schéma est versionné par migrations sea-orm-migration (voir
//! [`crate::migration`], issue #57 / C10).
//!
//! L'API publique reste [`IndexStore`] (chemin inchangé : `index::store::IndexStore`).

mod aliases;
pub mod entity;
mod entries;
mod profiles;
mod scans;
mod states;
mod stats;

use std::collections::BTreeSet;
use std::sync::{Arc, RwLock};

use sea_orm::{ConnectOptions, Database, DatabaseConnection};
use tokio::sync::{Mutex, MutexGuard};

use crate::error::Result;

/// Store du Hub (index global + profils de membres), clonable (connexion
/// partagée).
#[derive(Clone)]
pub struct IndexStore {
    pub(crate) db: DatabaseConnection,
    /// Membres dont les entrées sont masquées à la lecture (ADR 0009).
    hidden: Arc<RwLock<BTreeSet<String>>>,
    /// Une écriture à la fois, servies dans l'ordre d'arrivée : SQLite n'a
    /// pas de file d'attente, un scan y prendrait le verrou à chaque fois.
    writes: Arc<Mutex<()>>,
}

impl IndexStore {
    pub async fn connect(database_url: &str) -> Result<Self> {
        let mut opt = ConnectOptions::new(database_url.to_string());
        opt.sqlx_logging(false);
        // SeaORM force `max_connections(1)` pour SQLite si non précisé
        // (driver sqlx_sqlite) : une transaction de scan occuperait alors
        // LA seule connexion et toute la facade attendrait derrière (slow
        // acquire sqlx de 10-20 s observés en prod). Pool modeste explicite :
        // en WAL, les lectures de la facade ne bloquent pas sur l'écriture
        // du scan. (`connect_memory` garde 1 : chaque connexion `sqlite::memory:`
        // a sa propre base.)
        opt.max_connections(5);
        // PRAGMA appliqués à chaque connexion du pool (via SqliteConnectOptions) :
        // WAL + synchronous=NORMAL (un commit ne fsync plus à chaque requête,
        // sinon ~1 s par INSERT sur disque lent → scan interminable) +
        // busy_timeout (écritures d'un autre processus, ex. `subnet scan` ; celles
        // du Hub passent par `write_turn`).
        opt.map_sqlx_sqlite_opts(|o| {
            o.pragma("journal_mode", "WAL")
                .pragma("synchronous", "NORMAL")
                .pragma("busy_timeout", "30000")
        });
        let db = Database::connect(opt).await?;
        Ok(Self::from_connection(db))
    }

    /// Store adossé à une connexion existante (ex. tests).
    pub fn from_connection(db: DatabaseConnection) -> Self {
        Self {
            db,
            hidden: Arc::default(),
            writes: Arc::default(),
        }
    }

    /// À prendre avant toute écriture (et avant d'ouvrir sa transaction).
    async fn write_turn(&self) -> MutexGuard<'_, ()> {
        self.writes.lock().await
    }

    /// Store SQLite **en mémoire** (tests) : une seule connexion, sinon
    /// chaque connexion `sqlite::memory:` aurait sa propre base.
    pub async fn connect_memory() -> Result<Self> {
        let mut opt = ConnectOptions::new("sqlite::memory:");
        opt.max_connections(1).sqlx_logging(false);
        let db = Database::connect(opt).await?;
        Ok(Self::from_connection(db))
    }

    /// Applique les migrations du schéma (sea-orm-migration, versionnées via
    /// `seaql_migrations` — issue #57 / C10, ADR 0004 option 3b). Idempotent :
    /// une migration déjà appliquée n'est pas rejouée.
    ///
    /// Tout le migrator tourne dans **une transaction sur une seule connexion**
    /// du pool : sur SQLite, `use_transaction` vaut false (hors Postgres), donc
    /// chaque migration s'exécute statement par statement ; avec un pool à
    /// plusieurs connexions, les statements d'une même migration iraient sur
    /// des connexions différentes et la course est possible (ex. « index
    /// already exists » observé au migrate avec pool > 1). La transaction
    /// globale rend l'ensemble strictement ordonné et atomique.
    pub async fn migrate(&self) -> Result<()> {
        use sea_orm::TransactionTrait;
        use sea_orm_migration::MigratorTrait;
        let txn = self.db.begin().await?;
        crate::migration::Migrator::up(&txn, None).await?;
        txn.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::{EntryKind, IndexEntry, MatchStatus};
    use super::*;
    use crate::domain::{ComposedId, LocalId, MemberId, MusicBrainzId};

    pub(crate) async fn in_memory_store() -> Result<IndexStore> {
        let store = IndexStore::connect_memory().await?;
        store.migrate().await?;
        Ok(store)
    }

    pub(crate) fn entry(member: &str, local: &str) -> IndexEntry {
        IndexEntry {
            kind: EntryKind::Track,
            mbid: Some(MusicBrainzId("mbid-1".into())),
            member: MemberId(member.into()),
            local_id: LocalId(local.into()),
            parent_local_id: None,
            title: "Titre".into(),
            artist: "Artiste".into(),
            album: "Album".into(),
            year: Some(2026),
            match_status: MatchStatus::ExactMbid,
            entry_key: String::new(),
            score: None,
            media: Default::default(),
        }
    }

    /// Critère issue #3 : round-trip id local <-> id composé, avec provenance
    /// vérifiable en base (member/local_id stockés séparément, retrouvés via
    /// l'id composé re-parsé depuis sa forme textuelle).
    #[tokio::test]
    async fn round_trip_composed_id_via_base() {
        let store = in_memory_store().await.expect("store en mémoire");
        let e = entry("navidrome1", "tr-42");
        store.upsert(&e, "scan-test").await.expect("upsert");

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
        store
            .upsert_batch(&entries, "scan-test")
            .await
            .expect("batch");
        assert_eq!(store.count().await.unwrap(), 500);

        // Un lot contenant un segment invalide est rejeté intégralement.
        let mut bad = entries.clone();
        bad.push(IndexEntry {
            local_id: LocalId("so.bad".into()),
            ..entry("navidrome1", "x")
        });
        assert!(store.upsert_batch(&bad, "scan-test").await.is_err());
        assert_eq!(store.count().await.unwrap(), 500, "lot invalide non écrit");
    }

    /// Régression : le pool de la base **fichier** a plusieurs connexions.
    /// SeaORM force `max_connections(1)` pour SQLite si non précisé : une
    /// transaction de scan occuperait alors LA seule connexion et toute
    /// lecture de la facade attendrait derrière (slow acquire sqlx de
    /// 10-20 s observés en production pendant les scans). Ici, une transaction
    /// ouverte — qui écrit, donc occupe une connexion ET le verrou
    /// d'écriture SQLite — ne bloque pas une lecture concurrente (WAL).
    #[tokio::test]
    async fn lecture_concurrente_pendant_transaction_ouverte_base_fichier() {
        use sea_orm::TransactionTrait;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("horloge")
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("subnet-pool-{}-{nanos}.db", std::process::id()));
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let store = IndexStore::connect(&url).await.expect("connect fichier");
        store.migrate().await.expect("migrations");

        // Transaction ouverte + écriture (verrou d'écriture pris), comme un
        // lot de scan en cours ; jamais commitée.
        let txn = store.db.begin().await.expect("begin");
        super::scans::delete_scan_raw(&txn, &MemberId("m".into()))
            .await
            .expect("écriture dans la transaction");

        // Lecture concurrente (facade) : doit aboutir immédiatement sur une
        // autre connexion du pool. Avec un pool à 1, l'acquire attendrait
        // 30 s (timeout sqlx) → le garde-fou de 5 s échoue.
        let lu = tokio::time::timeout(std::time::Duration::from_secs(5), store.count())
            .await
            .expect("lecture bloquée par la transaction : pool à 1 connexion");
        assert_eq!(lu.expect("count"), 0);
        drop(txn);

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(format!("{}-wal", path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", path.display()));
    }

    /// Un scan écrit des milliers d'entrées d'un coup : une autre écriture
    /// passe entre deux paquets, sans attendre la fin du lot.
    #[tokio::test]
    async fn une_ecriture_passe_pendant_un_gros_lot() {
        let store = in_memory_store().await.expect("store en mémoire");
        let entries: Vec<IndexEntry> = (0..2000)
            .map(|i| IndexEntry {
                local_id: LocalId(format!("so-{i}")),
                ..entry("nas", "x")
            })
            .collect();
        let other = async {
            while store.count().await.unwrap() == 0 {
                tokio::task::yield_now().await;
            }
            store
                .set_disabled(&MemberId("b".into()), false)
                .await
                .unwrap();
            store.count().await.unwrap()
        };
        let (batch, written) = tokio::join!(store.upsert_batch(&entries, "s"), other);
        batch.unwrap();
        assert!(written < 2000, "l'écriture a attendu tout le lot");
        assert_eq!(store.count().await.unwrap(), 2000);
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
            store.upsert_batch(chunk, "scan-bench").await.unwrap();
        }
        let elapsed = start.elapsed();
        println!("2000 entrées (20 lots de 100) en {elapsed:?}");
        assert_eq!(store.count().await.unwrap(), 2000);
        let _ = std::fs::remove_file(&path);
    }

    /// Issue #54 (C7, invariant §5) : un membre retiré du manifeste voit ses
    /// entrées purgées au démarrage — test dédié « pas d'orphelines ».
    #[tokio::test]
    async fn purge_absent_members_ne_laisse_pas_d_orphelines() {
        let store = in_memory_store().await.expect("store en mémoire");
        store
            .upsert(&entry("ancien", "a1"), "scan-old")
            .await
            .expect("upsert ancien");
        store
            .upsert(&entry("actuel", "b1"), "scan-old")
            .await
            .expect("upsert actuel");

        // Le manifeste ne contient plus que « actuel ».
        let purged = store
            .purge_absent_members(&[MemberId("actuel".into())])
            .await
            .expect("purge");
        assert_eq!(purged, 1);
        assert_eq!(store.count().await.unwrap(), 1);

        let orpheline = ComposedId::new(MemberId("ancien".into()), LocalId("a1".into()));
        assert!(
            store.find_by_composed(&orpheline).await.unwrap().is_empty(),
            "l'entrée de l'ancien membre est purgée"
        );
        let reste = ComposedId::new(MemberId("actuel".into()), LocalId("b1".into()));
        assert_eq!(store.find_by_composed(&reste).await.unwrap().len(), 1);

        // Manifeste vide : tout est orphelin.
        let purged = store.purge_absent_members(&[]).await.expect("purge vide");
        assert_eq!(purged, 1);
        assert_eq!(store.count().await.unwrap(), 0);
    }

    /// Issue #55 (C8) : un `match_status` inconnu en base est une donnée
    /// corrompue — la lecture échoue avec une erreur tracée, elle n'est
    /// jamais assimilée à `WeakMatch`.
    #[tokio::test]
    async fn match_status_inconnu_en_base_est_une_erreur() {
        use super::entity::index_entry;
        use sea_orm::{ActiveModelTrait, Set};

        let store = in_memory_store().await.expect("store en mémoire");
        // Écriture directe d'une ligne corrompue (hors upsert, qui valide).
        index_entry::ActiveModel {
            member: Set("nas".into()),
            local_id: Set("tr-1".into()),
            kind: Set("track".into()),
            parent_local_id: Set(None),
            mbid: Set(None),
            title: Set("Titre".into()),
            artist: Set("Artiste".into()),
            album: Set("Album".into()),
            year: Set(None),
            match_status: Set("bogus".into()),
            entry_key: Set("heur:titre|artiste|-".into()),
            score: Set(None),
            track: Set(None),
            disc: Set(None),
            duration: Set(None),
            created: Set(None),
            cover_art: Set(None),
            title_norm: Set("titre".into()),
            artist_norm: Set("artiste".into()),
            scan_id: Set("scan-x".into()),
        }
        .insert(&store.db)
        .await
        .expect("insert ligne corrompue");

        // Lecture par ID composé : erreur, pas de WeakMatch.
        let id = ComposedId::new(MemberId("nas".into()), LocalId("tr-1".into()));
        let err = store
            .find_by_composed(&id)
            .await
            .expect_err("match_status inconnu = erreur");
        assert!(matches!(err, crate::error::Error::Store(_)));

        // La recherche aussi propage l'erreur (elle lit les mêmes lignes).
        assert!(store.search("Titre", 10).await.is_err());
    }

    /// Issue #56 (C9) : les jokers LIKE de la requête sont échappés
    /// (`ESCAPE '|'`) — « 100% » ne renvoie que les titres contenant
    /// littéralement « 100% », pas tout le catalogue.
    #[tokio::test]
    async fn find_children_of_ne_rend_que_le_type_demande() {
        let store = in_memory_store().await.expect("store en mémoire");
        for (local, kind) in [("t1", EntryKind::Track), ("a1", EntryKind::Album)] {
            let child = IndexEntry {
                kind,
                parent_local_id: Some(LocalId("p1".into())),
                ..entry("nas", local)
            };
            store.upsert(&child, "scan-test").await.unwrap();
        }

        let found = store
            .find_children_of(
                &MemberId("nas".into()),
                &[LocalId("p1".into())],
                EntryKind::Track,
            )
            .await
            .unwrap();
        let ids: Vec<&str> = found.iter().map(|e| e.local_id.0.as_str()).collect();
        assert_eq!(ids, vec!["t1"]);
    }

    /// L'index plein texte (ADR 0006) suit les insertions, les changements de
    /// titre et les suppressions ; la requête reste un texte littéral.
    #[tokio::test]
    async fn la_recherche_suit_les_ecritures_de_l_index() {
        let store = in_memory_store().await.expect("store en mémoire");
        let found = |q: &'static str| {
            let store = &store;
            async move { store.search(q, 10).await.unwrap().len() }
        };
        let mk = |title: &str| IndexEntry {
            title: title.into(),
            ..entry("nas", "t1")
        };

        store.upsert(&mk("Été \"Indien\""), "s1").await.unwrap();
        assert_eq!(found("été \"indien").await, 1, "casse et guillemets");
        assert_eq!(found("Ét").await, 1, "moins de 3 caractères");

        store.upsert(&mk("Automne"), "s2").await.unwrap();
        assert_eq!(found("indien").await, 0);
        assert_eq!(found("tomn").await, 1, "milieu de mot");

        store
            .purge_absent_members(&[])
            .await
            .expect("purge de tous les membres");
        assert_eq!(found("tomn").await, 0);
    }

    #[tokio::test]
    async fn search_echappe_les_jokers_like() {
        let store = in_memory_store().await.expect("store en mémoire");
        let mk = |local: &str, title: &str| IndexEntry {
            local_id: LocalId(local.into()),
            title: title.into(),
            ..entry("nas", "x")
        };
        store
            .upsert(&mk("t1", "100% Coverage"), "scan-test")
            .await
            .unwrap();
        store
            .upsert(&mk("t2", "100x Coverage"), "scan-test")
            .await
            .unwrap();
        store
            .upsert(&mk("t3", "playlist"), "scan-test")
            .await
            .unwrap();

        let res = store.search("100%", 100).await.expect("search");
        let titles: Vec<&str> = res.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["100% Coverage"],
            "seul le titre littéral matche"
        );

        // « _ » aussi est un littéral maintenant.
        let res = store.search("100x", 100).await.unwrap();
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].title, "100x Coverage");
    }

    /// Lot contenant deux entrées sans MBID de même forme normalisée : la
    /// seconde réutilise le cache de candidats du lot (`Entry::Occupied`) et
    /// trouve la première comme candidat intra-lot — même `entry_key`,
    /// score tracé des deux côtés.
    #[tokio::test]
    async fn upsert_batch_meme_cle_heur_dans_le_lot_candidat_intra_lot() {
        let store = in_memory_store().await.expect("store en mémoire");
        let mk = |local: &str, title: &str| IndexEntry {
            mbid: None,
            local_id: LocalId(local.into()),
            title: title.into(),
            artist: "Artiste A".into(),
            year: Some(2020),
            ..entry("nas", "x")
        };
        let a = mk("x-1", "Love Song");
        let b = mk("x-2", "LÖVE song!"); // même forme normalisée
        store
            .upsert_batch(&[a, b], "scan-test")
            .await
            .expect("batch");

        let fa = store
            .find_by_composed(&ComposedId::new(
                MemberId("nas".into()),
                LocalId("x-1".into()),
            ))
            .await
            .unwrap()
            .pop()
            .unwrap();
        let fb = store
            .find_by_composed(&ComposedId::new(
                MemberId("nas".into()),
                LocalId("x-2".into()),
            ))
            .await
            .unwrap()
            .pop()
            .unwrap();
        assert_eq!(
            fa.entry_key, fb.entry_key,
            "même clé heuristique normalisée"
        );
        assert!(
            fb.score.is_some_and(|s| s >= 0.99),
            "candidat intra-lot scoré, score = {:?}",
            fb.score
        );
        assert!(fa.score.is_some_and(|s| s >= 0.99));
    }

    /// Album et morceau éponymes du même artiste, sans MBID : ce sont deux
    /// entités distinctes, jamais candidates l'une de l'autre (ADR 0002 :
    /// fallback heuristique par `kind`).
    fn album_et_morceau_eponymes() -> (IndexEntry, IndexEntry) {
        let mk = |kind, local: &str| IndexEntry {
            kind,
            mbid: None,
            local_id: LocalId(local.into()),
            title: "Love Song".into(),
            artist: "Artiste A".into(),
            ..entry("nas", "x")
        };
        (mk(EntryKind::Album, "al-1"), mk(EntryKind::Track, "tr-1"))
    }

    async fn score_of(store: &IndexStore, local: &str) -> Option<f64> {
        store
            .find_by_composed(&ComposedId::new(
                MemberId("nas".into()),
                LocalId(local.into()),
            ))
            .await
            .unwrap()
            .pop()
            .unwrap()
            .score
    }

    #[tokio::test]
    async fn candidat_heuristique_en_base_limite_au_meme_kind() {
        let store = in_memory_store().await.expect("store en mémoire");
        let (album, track) = album_et_morceau_eponymes();
        store.upsert_batch(&[album], "scan-1").await.unwrap();
        store.upsert_batch(&[track], "scan-1").await.unwrap();
        assert_eq!(score_of(&store, "tr-1").await, None, "album non candidat");
    }

    #[tokio::test]
    async fn candidat_heuristique_intra_lot_limite_au_meme_kind() {
        let store = in_memory_store().await.expect("store en mémoire");
        let (album, track) = album_et_morceau_eponymes();
        store.upsert_batch(&[album, track], "scan-1").await.unwrap();
        assert_eq!(score_of(&store, "tr-1").await, None, "album non candidat");
        assert_eq!(score_of(&store, "al-1").await, None, "morceau non candidat");
    }

    /// Un segment hors schéma (ici '.' dans l'id local) n'est jamais écrit.
    #[tokio::test]
    async fn upsert_rejette_un_segment_invalide() {
        let store = in_memory_store().await.expect("store en mémoire");
        let bad = entry("navidrome1", "tr.42");
        let err = store
            .upsert(&bad, "scan-test")
            .await
            .expect_err("segment invalide rejeté");
        assert!(matches!(err, crate::error::Error::Config(_)));
        // Rien n'a été écrit.
        let all = store.search("", 100).await.expect("search vide autorisée");
        assert!(all.is_empty());
    }
}
