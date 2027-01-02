//! Table `member_profiles` (profils de capacités des membres, issue #6) :
//! requêtes par **query builder SeaORM typé** + conversions entity ↔
//! [`MemberProfile`].

use sea_orm::sea_query::OnConflict;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QueryOrder, Set};

use crate::domain::MemberId;
use crate::error::{Error, Result};
use crate::registry::profile::MemberProfile;

use super::entity::member_profile;
use super::IndexStore;

/// Domaine → entity (les extensions partent sérialisées en JSON).
fn to_active_model(p: &MemberProfile) -> Result<member_profile::ActiveModel> {
    let capabilities_json = serde_json::to_string(&p.capabilities)
        .map_err(|e| Error::Config(format!("sérialisation du profil: {e}")))?;
    Ok(member_profile::ActiveModel {
        member: Set(p.member.to_string()),
        url: Set(p.url.clone()),
        healthy: Set(p.healthy),
        announced: Set(p.announced),
        server_version: Set(p.server_version.clone()),
        capabilities_json: Set(capabilities_json),
        updated_at: Set(p.updated_at),
    })
}

/// Entity → domaine.
fn model_to_profile(m: member_profile::Model) -> Result<MemberProfile> {
    let capabilities = serde_json::from_str(&m.capabilities_json)
        .map_err(|e| Error::Config(format!("profil membre illisible en base: {e}")))?;
    Ok(MemberProfile {
        member: MemberId(m.member),
        url: m.url,
        healthy: m.healthy,
        announced: m.announced,
        server_version: m.server_version,
        capabilities,
        updated_at: m.updated_at,
    })
}

/// Colonnes mises à jour en cas de conflit (upsert sur la clé `member`).
const UPSERT_COLUMNS: [member_profile::Column; 6] = [
    member_profile::Column::Url,
    member_profile::Column::Healthy,
    member_profile::Column::Announced,
    member_profile::Column::ServerVersion,
    member_profile::Column::CapabilitiesJson,
    member_profile::Column::UpdatedAt,
];

impl IndexStore {
    /// Persiste (upsert) le profil de capacités d'un membre (issue #6, B2).
    pub async fn upsert_member_profile(&self, p: &MemberProfile) -> Result<()> {
        let _turn = self.write_turn().await;
        member_profile::Entity::insert(to_active_model(p)?)
            .on_conflict(
                OnConflict::column(member_profile::Column::Member)
                    .update_columns(UPSERT_COLUMNS)
                    .to_owned(),
            )
            .exec(&self.db)
            .await?;
        Ok(())
    }

    /// Tous les profils de membres persistés (issue #6, affichage `subnet members`).
    pub async fn member_profiles(&self) -> Result<Vec<MemberProfile>> {
        let rows = member_profile::Entity::find()
            .order_by_asc(member_profile::Column::Member)
            .all(&self.db)
            .await?;
        rows.into_iter().map(model_to_profile).collect()
    }

    /// Profil persisté d'un membre, s'il a déjà été découvert.
    pub async fn member_profile(&self, member: &MemberId) -> Result<Option<MemberProfile>> {
        let row = member_profile::Entity::find()
            .filter(member_profile::Column::Member.eq(member.to_string()))
            .one(&self.db)
            .await?;
        row.map(model_to_profile).transpose()
    }

    /// Supprime les profils des membres qui ne sont plus dans le registre
    /// (membre retiré du manifeste) : pas de profil orphelin persistant.
    /// Retourne le nombre de profils supprimés.
    pub async fn prune_member_profiles_except(&self, keep: &[MemberId]) -> Result<u64> {
        let _turn = self.write_turn().await;
        let all = self.member_profiles().await?;
        let mut removed = 0u64;
        for p in all {
            if !keep.contains(&p.member) {
                let res = member_profile::Entity::delete_many()
                    .filter(member_profile::Column::Member.eq(p.member.to_string()))
                    .exec(&self.db)
                    .await?;
                removed += res.rows_affected;
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::in_memory_store;
    use super::*;
    use crate::client::models::OpenSubsonicExtension;

    /// Issue #6 (B2) : round-trip d'un profil de capacités persisté en base,
    /// + prune des profils orphelins (membre retiré du registre).
    #[tokio::test]
    async fn round_trip_profil_membre_et_prune_orphelins() {
        let store = in_memory_store().await.expect("store en mémoire");
        let p = MemberProfile {
            member: MemberId("nas".into()),
            url: "http://nas.local:4040".into(),
            healthy: true,
            announced: true,
            server_version: Some("0.7.3".into()),
            capabilities: vec![OpenSubsonicExtension {
                name: "lyrics".into(),
                versions: vec![1, 2],
            }],
            updated_at: 1_765_000_000,
        };
        store
            .upsert_member_profile(&p)
            .await
            .expect("upsert profil");
        // Upsert = remplacement : même membre, profil mis à jour.
        let mut p2 = p.clone();
        p2.healthy = false;
        p2.announced = false;
        p2.capabilities = Vec::new();
        store.upsert_member_profile(&p2).await.expect("upsert v2");

        let got = store
            .member_profile(&MemberId("nas".into()))
            .await
            .expect("lecture")
            .expect("profil présent");
        assert_eq!(got, p2, "round-trip exact après mise à jour");
        assert_eq!(store.member_profiles().await.unwrap().len(), 1);

        // Membre retiré du registre → profil orphelin supprimé au prune.
        let removed = store
            .prune_member_profiles_except(&[MemberId("autre".into())])
            .await
            .expect("prune");
        assert_eq!(removed, 1);
        assert!(store
            .member_profile(&MemberId("nas".into()))
            .await
            .unwrap()
            .is_none());
    }
}
