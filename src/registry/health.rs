//! Sonde de santé continue des membres (issue #7, B3) : `ping` périodique +
//! découverte des capacités, via le client OpenSubsonic typé. Chaque
//! découverte met à jour le [`MemberStatus`] en mémoire **et persiste le
//! profil du membre en base** (issue #6) via [`IndexStore`].
//!
//! La bascule est immédiate : dès qu'un `ping` KO est constaté, le membre
//! passe `down` et les requêtes suivantes l'esquivent sans erreur côté client
//! (les autres membres disponibles répondent ; si tous sont `down`, la
//! facade répond 503 « aucun membre sain disponible » proprement).

use std::collections::HashMap;

use crate::client::ClientError;
use crate::domain::MemberId;
use crate::index::store::IndexStore;

use super::member::Member;
use super::profile::{now_unix, MemberProfile};
use super::status::MemberStatus;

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

    /// Met à jour le [`MemberStatus`]/`server_version`/`capabilities` de chaque
    /// membre, puis persiste un [`MemberProfile`] par membre dans `store` et
    /// supprime les profils orphelins (membres retirés du registre).
    ///
    /// Statut (issue #7) :
    /// - `ping` KO → `Down` (indisponible, esquivé) ;
    /// - `ping` OK + extensions annoncées → `Up` ;
    /// - `ping` OK sans annonce (Subsonic pur, noyau 1.13+) → `Degraded`
    ///   (disponible, mais le Hub se restreint au noyau pour lui, invariant §4) ;
    /// - extensions illisibles (autre erreur) → `Degraded` par précaution :
    ///   une capacité non confirmée n'est jamais supposée.
    pub async fn refresh(&self, members: &mut HashMap<MemberId, Member>, store: &IndexStore) {
        let mut keep: Vec<MemberId> = Vec::with_capacity(members.len());
        for member in members.values_mut() {
            keep.push(member.id.clone());
            if member.disabled {
                continue;
            }
            let client = member.client();
            match client.ping().await {
                Ok(p) => {
                    member.server_version = p.server_version.clone();
                    let mut announced = false;
                    match client.get_open_subsonic_extensions().await {
                        Ok(exts) => {
                            announced = true;
                            member.capabilities = exts;
                        }
                        Err(ClientError::Subsonic { code: 0, message }) => {
                            // Endpoint inconnu du serveur (Subsonic pur) : dégradation
                            // au noyau 1.13+, tracée en info — pas un warning bloquant.
                            tracing::info!(
                                member = %member.id, err = %message,
                                "pas d'extensions OpenSubsonic annoncées : membre en mode noyau Subsonic 1.13+"
                            );
                            member.capabilities = Vec::new();
                        }
                        Err(ClientError::HttpStatus(status))
                            if status == reqwest::StatusCode::NOT_FOUND =>
                        {
                            tracing::info!(
                                member = %member.id,
                                "pas d'extensions OpenSubsonic annoncées : membre en mode noyau Subsonic 1.13+"
                            );
                            member.capabilities = Vec::new();
                        }
                        Err(ClientError::Subsonic { code, message }) => {
                            tracing::warn!(member = %member.id, code, err = %message, "extensions illisibles : mode noyau par précaution");
                            member.capabilities = Vec::new();
                        }
                        Err(e) => {
                            tracing::warn!(member = %member.id, error = %e, "extensions illisibles : mode noyau par précaution");
                            member.capabilities = Vec::new();
                        }
                    }
                    member.status = if announced {
                        MemberStatus::Up
                    } else {
                        MemberStatus::Degraded
                    };
                    let profile = MemberProfile::snapshot(member, announced, now_unix());
                    if let Err(e) = store.upsert_member_profile(&profile).await {
                        tracing::warn!(member = %member.id, error = %e, "persistance du profil en échec");
                    }
                }
                Err(e) => {
                    tracing::warn!(member = %member.id, error = %e, "ping KO : membre down (esquivé)");
                    member.status = MemberStatus::Down;
                    member.server_version = None;
                    member.capabilities = Vec::new();
                    let profile = MemberProfile::snapshot(member, false, now_unix());
                    if let Err(e) = store.upsert_member_profile(&profile).await {
                        tracing::warn!(member = %member.id, error = %e, "persistance du profil en échec");
                    }
                }
            }
            // **Métrique registre** (issue #22 / F1) : statut de santé de
            // chaque membre à chaque sonde (jamais de credential).
            tracing::info!(metric = "registry.health", member = %member.id, status = %member.status, version = ?member.server_version, capabilities = %member.capabilities.len(), "sonde santé du membre");
            tracing::debug!(member = %member.id, status = %member.status, "santé du membre");
        }
        // Profils des membres retirés du registre : supprimés (pas d'orphelin).
        if let Err(e) = store.prune_member_profiles_except(&keep).await {
            tracing::warn!(error = %e, "nettoyage des profils orphelins en échec");
        }
    }
}
