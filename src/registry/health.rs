//! Sonde de santé des membres : `ping` + découverte des capacités,
//! via le client OpenSubsonic typé. Chaque découverte **persiste** le
//! profil du membre en base (issue #6, B2) via [`IndexStore`].

use std::collections::HashMap;

use crate::client::ClientError;
use crate::domain::MemberId;
use crate::index::store::IndexStore;

use super::member::Member;
use super::profile::{now_unix, MemberProfile};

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

    /// Met à jour `healthy`/`server_version`/`capabilities` de chaque membre,
    /// puis persiste un [`MemberProfile`] par membre dans `store` et supprime
    /// les profils orphelins (membres retirés du registre).
    ///
    /// Dégradation propre (invariant `docs/ai/invariants.md` §4) :
    /// - `ping` KO → membre dégradé (`healthy=false`), profil persisté tel
    ///   quel, aucune requête ne lui sera adressée ;
    /// - `getOpenSubsonicExtensions` absent/refusé (Subsonic pur, noyau 1.13+
    ///   sans annonce) → `announced=false`, capacités vides, log `info`
    ///   (pas un warning) : le Hub se restreint au noyau 1.13+ pour ce
    ///   membre et ne tentera aucun appel hors noyau ;
    /// - extensions illisibles (autre erreur) → par précaution `announced=false`
    ///   et capacités vides (warn) : une capacité non confirmée n'est
    ///   jamais supposée.
    pub async fn refresh(&self, members: &mut HashMap<MemberId, Member>, store: &IndexStore) {
        let mut keep: Vec<MemberId> = Vec::with_capacity(members.len());
        for member in members.values_mut() {
            keep.push(member.id.clone());
            let client = member.client();
            match client.ping().await {
                Ok(p) => {
                    member.healthy = true;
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
                    let profile = MemberProfile::snapshot(member, announced, now_unix());
                    if let Err(e) = store.upsert_member_profile(&profile).await {
                        tracing::warn!(member = %member.id, error = %e, "persistance du profil en échec");
                    }
                }
                Err(e) => {
                    tracing::warn!(member = %member.id, error = %e, "ping KO : membre dégradé");
                    member.healthy = false;
                    member.server_version = None;
                    member.capabilities = Vec::new();
                    let profile = MemberProfile::snapshot(member, false, now_unix());
                    if let Err(e) = store.upsert_member_profile(&profile).await {
                        tracing::warn!(member = %member.id, error = %e, "persistance du profil en échec");
                    }
                }
            }
            tracing::debug!(member = %member.id, healthy = member.healthy, "santé du membre");
        }
        // Profils des membres retirés du registre : supprimés (pas d'orphelin).
        if let Err(e) = store.prune_member_profiles_except(&keep).await {
            tracing::warn!(error = %e, "nettoyage des profils orphelins en échec");
        }
    }
}
