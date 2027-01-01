//! Table `id_aliases` : correspondance identifiant composé ↔ numéro (ADR 0007).

use std::collections::HashMap;

use sea_orm::sea_query::OnConflict;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Set};

use crate::error::Result;

use super::entity::id_alias;
use super::IndexStore;

/// Borne des paramètres SQL d'un lot.
const BATCH: usize = 500;

impl IndexStore {
    /// Numéro de chaque identifiant de `composed`, attribué au besoin.
    pub async fn aliases_for(&self, composed: &[String]) -> Result<HashMap<String, i64>> {
        let mut out = HashMap::new();
        for chunk in composed.chunks(BATCH) {
            out.extend(self.known_aliases(chunk).await?);
            // N'écrire que les nouveaux : une écriture, même sans effet,
            // attendrait la fin du lot de scan en cours.
            let missing: Vec<String> = chunk
                .iter()
                .filter(|c| !out.contains_key(*c))
                .cloned()
                .collect();
            if missing.is_empty() {
                continue;
            }
            let new = missing.iter().map(|c| id_alias::ActiveModel {
                composed: Set(c.clone()),
                ..Default::default()
            });
            let _turn = self.write_turn().await;
            id_alias::Entity::insert_many(new)
                .on_conflict(
                    OnConflict::column(id_alias::Column::Composed)
                        .do_nothing()
                        .to_owned(),
                )
                .exec_without_returning(&self.db)
                .await?;
            out.extend(self.known_aliases(&missing).await?);
        }
        Ok(out)
    }

    async fn known_aliases(&self, composed: &[String]) -> Result<Vec<(String, i64)>> {
        let rows = id_alias::Entity::find()
            .filter(id_alias::Column::Composed.is_in(composed.iter().cloned()))
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(|r| (r.composed, r.number)).collect())
    }

    /// Identifiant composé du numéro `number`, s'il a été attribué.
    pub async fn composed_of_alias(&self, number: i64) -> Result<Option<String>> {
        let row = id_alias::Entity::find_by_id(number).one(&self.db).await?;
        Ok(row.map(|r| r.composed))
    }
}
