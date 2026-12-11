//! Entity de la table `index_entries` (index global, pivot MBID).
//!
//! Clé primaire composée `(member, local_id)` : la provenance reste vérifiable
//! en base (invariant §1, colonnes séparées, jamais d'id « nu »).

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "index_entries")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub member: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub local_id: String,
    pub mbid: Option<String>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub year: Option<i64>,
    pub match_status: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
