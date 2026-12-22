//! Administration des bibliothèques (ADR 0009) : désactiver, réactiver,
//! supprimer. Logique commune à l'interface web et au CLI.

use std::path::Path;

use crate::app::AppState;
use crate::config::{Config, UserConfig};
use crate::domain::MemberId;
use crate::error::{Error, Result};
use crate::index::store::IndexStore;
use crate::registry::manifest::SignedManifest;

/// Garde-fous avant de désactiver ou supprimer `id` ; `active` : les membres
/// actuellement actifs.
fn guard(users: &[UserConfig], active: &[MemberId], id: &MemberId) -> Result<()> {
    if let Some(u) = users
        .iter()
        .find(|u| u.home_member.as_deref() == Some(id.0.as_str()))
    {
        return Err(Error::BadRequest(format!(
            "'{id}' est la bibliothèque de rattachement de l'utilisateur '{}'",
            u.name
        )));
    }
    if !active.iter().any(|m| m != id) {
        return Err(Error::BadRequest(format!(
            "'{id}' est la dernière bibliothèque active"
        )));
    }
    Ok(())
}

/// Retire `id` du manifeste signé (réécrit) puis purge son index. Retourne le
/// nombre de membres restants et d'entrées purgées.
pub async fn remove_from_cluster(
    config: &Config,
    store: &IndexStore,
    id: &MemberId,
) -> Result<(usize, u64)> {
    let secret = config.manifest_secret_bytes()?;
    let path = Path::new(&config.manifest_path);
    let mut body = SignedManifest::load(path, &secret)?.manifest;
    let disabled = store.disabled_members().await?;
    let active: Vec<MemberId> = body
        .members
        .iter()
        .map(|m| MemberId(m.id.clone()))
        .filter(|m| !disabled.contains(m))
        .collect();
    let before = body.members.len();
    body.members.retain(|m| m.id != id.0);
    if body.members.len() == before {
        return Err(Error::UnknownMember(id.0.clone()));
    }
    guard(&config.users, &active, id)?;
    body.validate()?;
    SignedManifest::save(&body, path, &secret)?;
    let purged = store.delete_member(id).await?;
    Ok((body.members.len(), purged))
}

impl AppState {
    /// Désactive (index conservé mais masqué) ou réactive une bibliothèque,
    /// à chaud.
    pub async fn set_member_enabled(&self, id: &MemberId, enabled: bool) -> Result<()> {
        let _lock = self.admin_lock.lock().await;
        let members = self.registry.members().await;
        if !members.iter().any(|m| &m.id == id) {
            return Err(Error::UnknownMember(id.0.clone()));
        }
        if !enabled {
            let active: Vec<MemberId> = members
                .into_iter()
                .filter(|m| !m.disabled)
                .map(|m| m.id)
                .collect();
            guard(&self.config.users, &active, id)?;
        }
        self.store.set_disabled(id, !enabled).await?;
        self.registry.set_disabled(id, !enabled).await;
        Ok(())
    }

    /// Supprime une bibliothèque du cluster, à chaud.
    pub async fn remove_member(&self, id: &MemberId) -> Result<()> {
        let _lock = self.admin_lock.lock().await;
        remove_from_cluster(&self.config, &self.store, id).await?;
        self.registry.remove(id).await;
        Ok(())
    }
}
