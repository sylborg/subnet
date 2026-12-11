//! Entity de la table `member_profiles` (profils de capacités des membres,
//! issue #6, B2). Les extensions sont stockées sérialisées en JSON
//! (`capabilities_json`).

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "member_profiles")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub member: String,
    pub url: String,
    pub healthy: bool,
    pub announced: bool,
    pub server_version: Option<String>,
    pub capabilities_json: String,
    pub updated_at: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
