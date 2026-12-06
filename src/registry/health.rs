//! Sonde de santé des membres : `ping` + découverte des capacités,
//! via le client OpenSubsonic typé.

use std::collections::HashMap;

use crate::client::ClientError;
use crate::domain::MemberId;

use super::member::Member;

pub struct HealthMonitor;

impl Default for HealthMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl HealthMonitor {
    pub fn new() -> Self {
        Self
    }

    /// Met à jour `healthy` et `capabilities` de chaque membre.
    pub async fn refresh(&self, members: &mut HashMap<MemberId, Member>) {
        for member in members.values_mut() {
            let client = member.client();
            member.healthy = client.ping().await.is_ok();
            if member.healthy {
                member.capabilities = match client.get_open_subsonic_extensions().await {
                    Ok(exts) => exts.into_iter().map(|e| e.name).collect(),
                    Err(ClientError::Subsonic { code, message }) => {
                        tracing::warn!(member = %member.id, code, %message, "extensions illisibles");
                        Vec::new()
                    }
                    Err(e) => {
                        tracing::warn!(member = %member.id, error = %e, "extensions illisibles");
                        Vec::new()
                    }
                };
            }
            tracing::debug!(member = %member.id, healthy = member.healthy, "santé du membre");
        }
    }
}
