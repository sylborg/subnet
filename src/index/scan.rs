//! Scans périodiques des membres (alimentation de l'index global).

use crate::error::Result;
use crate::registry::member::Member;
use crate::registry::Registry;

use super::store::IndexStore;

pub struct Scanner {
    store: IndexStore,
}

impl Scanner {
    pub fn new(store: IndexStore) -> Self {
        Self { store }
    }

    /// Scanne un membre via l'API OpenSubsonic et alimente l'index global.
    /// v1 : parcours artists → albums → morceaux, réconciliation par MBID.
    /// Retourne le nombre d'entrées indexées.
    pub async fn scan_member(&self, member: &Member) -> Result<usize> {
        // Amorçage via le client typé ; TODO(J1) : itérer getAlbumList2 / getAlbum,
        // upsert de chaque morceau dans l'index (pivot MBID).
        let artists = member.client().get_artists().await?;
        let count: usize = artists.index.iter().map(|i| i.artist.len()).sum();
        tracing::info!(member = %member.id, artists = count, "scan du membre");
        let _ = &self.store;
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
