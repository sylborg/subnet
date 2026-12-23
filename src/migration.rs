//! Migrations du schéma SQLite via **sea-orm-migration** (issue #57 / C10,
//! arbitrage tranché le 2026-12-13 : ADR 0004, option 3b).
//!
//! Le schéma est **généré depuis les entities SeaORM** (seule exception en SQL
//! brut : l'index plein texte m0009, ADR 0006) ;
//! `seaql_migrations` versionne les migrations appliquées, donc le DDL
//! `IF NOT EXISTS` ad hoc de l'ancien `schema.rs` disparaît : un schéma
//! existant évolue désormais par migrations ordonnées.

use sea_orm_migration::prelude::*;

mod m0001_create_index_schema;
mod m0002_scan_checkpoints;
mod m0003_reconciliation_keys;
mod m0004_entry_kind;
mod m0005_media_info;
mod m0006_kind_in_primary_key;
mod m0007_parent_index;
mod m0008_group_index;
mod m0009_fulltext_index;
mod m0010_id_aliases;
mod m0011_member_states;
mod m0012_cover_art;

pub struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m0001_create_index_schema::Migration),
            Box::new(m0002_scan_checkpoints::Migration),
            Box::new(m0003_reconciliation_keys::Migration),
            Box::new(m0004_entry_kind::Migration),
            Box::new(m0005_media_info::Migration),
            Box::new(m0006_kind_in_primary_key::Migration),
            Box::new(m0007_parent_index::Migration),
            Box::new(m0008_group_index::Migration),
            Box::new(m0009_fulltext_index::Migration),
            Box::new(m0010_id_aliases::Migration),
            Box::new(m0011_member_states::Migration),
            Box::new(m0012_cover_art::Migration),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{LocalId, MemberId, MusicBrainzId};
    use crate::index::model::{IndexEntry, MatchStatus};
    use crate::index::store::IndexStore;
    use sea_orm_migration::MigrationStatus;

    /// Issue #57 (C10) : les migrations sont versionnées (seaql_migrations),
    /// un second démarrage est un no-op, et les données sont conservées.
    #[tokio::test]
    async fn migrations_versionnees_et_donnees_conservees_au_redemarrage() {
        let store = IndexStore::connect_memory().await.expect("store mémoire");
        store.migrate().await.expect("migration v1");

        // m0001 enregistrée comme appliquée, plus rien en attente.
        let applied = Migrator::get_applied_migrations(&store.db)
            .await
            .expect("applied");
        let names: Vec<&str> = applied.iter().map(|m| m.name()).collect();
        assert!(
            applied
                .iter()
                .any(|m| m.name() == "m0001_create_index_schema"
                    && m.status() == MigrationStatus::Applied),
            "m0001 enregistrée Applied, trouvées : {names:?}"
        );
        assert!(Migrator::get_pending_migrations(&store.db)
            .await
            .unwrap()
            .is_empty());

        // Donnée écrite entre deux démarrages.
        store
            .upsert(
                &IndexEntry {
                    kind: crate::index::model::EntryKind::Track,
                    mbid: Some(MusicBrainzId("mbid-1".into())),
                    member: MemberId("nas".into()),
                    local_id: LocalId("tr-1".into()),
                    parent_local_id: None,
                    title: "Titre".into(),
                    artist: "Artiste".into(),
                    album: "Album".into(),
                    year: Some(2026),
                    match_status: MatchStatus::ExactMbid,
                    entry_key: String::new(),
                    score: None,
                    media: Default::default(),
                },
                "scan-test",
            )
            .await
            .expect("upsert");

        // « Second démarrage » : up est idempotent, la donnée est conservée.
        store.migrate().await.expect("migration au redémarrage");
        assert_eq!(store.count().await.unwrap(), 1);
    }

    /// m0003 (clés de réconciliation, issue #10) : le down n'est pas supporté
    /// (l'index est un cache re-dérivable, invariant §5) — erreur explicite,
    /// jamais de modification silencieuse du schéma.
    #[tokio::test]
    async fn m0003_down_non_supporte_renvoie_une_erreur() {
        let store = IndexStore::connect_memory().await.expect("store mémoire");
        store.migrate().await.expect("migrations appliquées");
        // Les six dernières (index, alias, états, pochettes) savent redescendre.
        let res = Migrator::down(&store.db, Some(7)).await;
        assert!(res.is_err(), "down m0003 = erreur explicite");
    }
}
