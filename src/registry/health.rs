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
    ///
    /// Dégradation propre (invariant `docs/ai/invariants.md` §4) :
    /// - `ping` KO → membre dégradé (`healthy=false`), capacités vidées,
    ///   aucune requête ne lui sera adressée ;
    /// - `getOpenSubsonicExtensions` absent/refusé (Subsonic pur, noyau 1.13+
    ///   sans extension) → capacités vides, log `info` (pas un warning) :
    ///   le Hub se restreint au noyau et ne tentera aucun appel hors noyau.
    pub async fn refresh(&self, members: &mut HashMap<MemberId, Member>) {
        for member in members.values_mut() {
            let client = member.client();
            member.healthy = client.ping().await.is_ok();
            member.capabilities = if member.healthy {
                match client.get_open_subsonic_extensions().await {
                    Ok(exts) => exts,
                    Err(ClientError::Subsonic { code: 0, message }) => {
                        // Endpoint inconnu du serveur (Subsonic pur) : dégradation
                        // au noyau 1.13+, tracée en info — pas un warning bloquant.
                        tracing::info!(
                            member = %member.id, err = %message,
                            "pas d'extensions OpenSubsonic annoncées : membre en mode noyau Subsonic 1.13+"
                        );
                        Vec::new()
                    }
                    Err(ClientError::HttpStatus(status))
                        if status == reqwest::StatusCode::NOT_FOUND =>
                    {
                        tracing::info!(
                            member = %member.id,
                            "pas d'extensions OpenSubsonic annoncées : membre en mode noyau Subsonic 1.13+"
                        );
                        Vec::new()
                    }
                    Err(ClientError::Subsonic { code, message }) => {
                        tracing::warn!(member = %member.id, code, err = %message, "extensions illisibles");
                        Vec::new()
                    }
                    Err(e) => {
                        tracing::warn!(member = %member.id, error = %e, "extensions illisibles");
                        Vec::new()
                    }
                }
            } else {
                tracing::warn!(member = %member.id, "ping KO : membre dégradé");
                Vec::new()
            };
            tracing::debug!(member = %member.id, healthy = member.healthy, "santé du membre");
        }
    }
}
