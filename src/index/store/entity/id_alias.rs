//! Entity de la table `id_aliases` : numéro donné à un identifiant composé
//! pour les clients qui exigent des ids numériques (ADR 0007). Ce n'est pas un
//! cache : un numéro attribué ne change plus.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "id_aliases")]
pub struct Model {
    #[sea_orm(primary_key)]
    pub number: i64,
    #[sea_orm(unique)]
    pub composed: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
