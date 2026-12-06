//! Scans périodiques des membres (alimentation de l'index global).

use reqwest::Client;

use crate::error::Result;
use crate::registry::member::Member;
use crate::registry::Registry;

use super::store::IndexStore;

pub struct Scanner {
    client: Client,
    store: IndexStore,
}

impl Scanner {
    pub fn new(store: IndexStore) -> Self {
        Self {
            client: Client::new(),
            store,
        }
    }

    /// Scanne un membre via l'API OpenSubsonic et alimente l'index global.
    /// v1 : parcours artists → albums → morceaux, réconciliation par MBID.
    /// Retourne le nombre d'entrées indexées.
    pub async fn scan_member(&self, member: &Member) -> Result<usize> {
        // TODO(J1) : itérer getArtists / getAlbumList2 / getAlbum, upsert par morceau.
        tracing::info!(member = %member.id, "scan du membre demandé");
        let _ = (&self.client, &self.store);
        Ok(0)
    }

    /// Scanne tous les membres sains du cluster.
    pub async fn scan_all(&self, registry: &Registry) -> Result<()> {
        for member in registry.members().await {
            if let Err(e) = self.scan_member(&member).await {
                tracing::warn!(member = %member.id, error = %e, "scan du membre en échec");
            }
        }
        Ok(())
    }
}
