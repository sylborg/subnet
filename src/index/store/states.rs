//! Bibliothèques masquées (ADR 0009) : état persisté des désactivées, et
//! filtre unique appliqué aux lectures de l'index.

use sea_orm::sea_query::OnConflict;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, Select, Set};

use crate::domain::MemberId;
use crate::error::Result;

use super::entity::{index_entry, member_state};
use super::IndexStore;

impl IndexStore {
    /// Bibliothèques désactivées.
    pub async fn disabled_members(&self) -> Result<Vec<MemberId>> {
        let rows = member_state::Entity::find()
            .filter(member_state::Column::Disabled.eq(true))
            .all(&self.db)
            .await?;
        Ok(rows.into_iter().map(|r| MemberId(r.member)).collect())
    }

    /// Persiste l'état puis masque (ou démasque) les entrées à la lecture.
    pub async fn set_disabled(&self, member: &MemberId, disabled: bool) -> Result<()> {
        let _turn = self.write_turn().await;
        member_state::Entity::insert(member_state::ActiveModel {
            member: Set(member.to_string()),
            disabled: Set(disabled),
        })
        .on_conflict(
            OnConflict::column(member_state::Column::Member)
                .update_column(member_state::Column::Disabled)
                .to_owned(),
        )
        .exec(&self.db)
        .await?;
        self.set_hidden(member, disabled);
        Ok(())
    }

    /// Masque (ou démasque) les entrées d'un membre, sans rien persister :
    /// elles restent en base mais aucune lecture ne les rend.
    pub fn set_hidden(&self, member: &MemberId, hidden: bool) {
        let mut set = self.hidden.write().unwrap_or_else(|e| e.into_inner());
        if hidden {
            set.insert(member.to_string());
        } else {
            set.remove(&member.to_string());
        }
    }

    /// Point de départ de **toute lecture** de l'index exposée aux clients.
    pub(super) fn visible(&self) -> Select<index_entry::Entity> {
        let set = self.hidden.read().unwrap_or_else(|e| e.into_inner());
        let select = index_entry::Entity::find();
        if set.is_empty() {
            return select;
        }
        select.filter(index_entry::Column::Member.is_not_in(set.iter().cloned()))
    }
}
