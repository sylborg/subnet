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
            let new = chunk.iter().map(|c| id_alias::ActiveModel {
                composed: Set(c.clone()),
                ..Default::default()
            });
            id_alias::Entity::insert_many(new)
                .on_conflict(
                    OnConflict::column(id_alias::Column::Composed)
                        .do_nothing()
                        .to_owned(),
                )
                .exec_without_returning(&self.db)
                .await?;
            let rows = id_alias::Entity::find()
                .filter(id_alias::Column::Composed.is_in(chunk.iter().cloned()))
                .all(&self.db)
                .await?;
            out.extend(rows.into_iter().map(|r| (r.composed, r.number)));
        }
        Ok(out)
    }

    /// Identifiant composé du numéro `number`, s'il a été attribué.
    pub async fn composed_of_alias(&self, number: i64) -> Result<Option<String>> {
        let row = id_alias::Entity::find_by_id(number).one(&self.db).await?;
        Ok(row.map(|r| r.composed))
    }
}
