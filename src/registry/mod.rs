//! Brique 2 — Registre du cluster.
//!
//! Manifeste de cluster v1 chargé depuis un JSON versionné signé HMAC (membres,
//! endpoints, transport, contact — issue #5), capacités découvertes via
//! `getOpenSubsonicExtensions`, santé via `ping`.

pub mod health;
pub mod manifest;
pub mod member;

use std::collections::HashMap;
use std::path::Path;

use tokio::sync::RwLock;

use crate::client::models::OpenSubsonicExtension;
use crate::domain::MemberId;
use crate::error::Result;

use health::HealthMonitor;
use manifest::{ResolvedMember, SignedManifest};
use member::Member;

pub struct Registry {
    members: RwLock<HashMap<MemberId, Member>>,
    manifest: SignedManifest,
    health: HealthMonitor,
}

impl Registry {
    /// Charge le manifeste signé depuis `manifest_path` (vérification HMAC +
    /// validation stricte, refus intégral si invalide), résout les credentials
    /// depuis l'environnement, construit le registre.
    pub fn load(
        manifest_path: &Path,
        secret: &[u8],
        request_timeout: std::time::Duration,
    ) -> Result<Self> {
        let signed = SignedManifest::load(manifest_path, secret)?;
        let resolved = signed.resolve_members()?;
        Self::from_resolved(signed, &resolved, request_timeout)
    }

    /// Construit le registre depuis un manifeste déjà chargé/vérifié et ses
    /// membres résolus (les deux issus du même `SignedManifest::load`).
    pub fn from_resolved(
        manifest: SignedManifest,
        resolved: &[ResolvedMember],
        request_timeout: std::time::Duration,
    ) -> Result<Self> {
        // Defense in depth : re-validation du schéma (load l'a déjà validé).
        manifest.manifest.validate()?;
        let members = resolved
            .iter()
            .map(|r| {
                (
                    MemberId(r.def.id.clone()),
                    Member::from_manifest(&r.def, &r.credential, request_timeout),
                )
            })
            .collect();
        Ok(Self {
            members: RwLock::new(members),
            manifest,
            health: HealthMonitor::new(),
        })
    }

    pub async fn members(&self) -> Vec<Member> {
        self.members.read().await.values().cloned().collect()
    }

    /// Membres sains (`ping` OK) : seuls destinataires des requêtes du Hub.
    pub async fn healthy_members(&self) -> Vec<Member> {
        self.members
            .read()
            .await
            .values()
            .filter(|m| m.healthy)
            .cloned()
            .collect()
    }

    pub async fn get(&self, id: &MemberId) -> Option<Member> {
        self.members.read().await.get(id).cloned()
    }

    /// Capacités agrégées du cluster : union des extensions annoncées par les
    /// membres sains, versions fusionnées (max par nom).
    pub async fn capabilities(&self) -> Vec<OpenSubsonicExtension> {
        use std::collections::BTreeMap;
        let members = self.members.read().await;
        let mut by_name: BTreeMap<String, Vec<i64>> = BTreeMap::new();
        for m in members.values().filter(|m| m.healthy) {
            for ext in &m.capabilities {
                let versions = by_name.entry(ext.name.clone()).or_default();
                for v in &ext.versions {
                    if !versions.contains(v) {
                        versions.push(*v);
                    }
                }
            }
        }
        by_name
            .into_iter()
            .map(|(name, mut versions)| {
                versions.sort_unstable();
                OpenSubsonicExtension { name, versions }
            })
            .collect()
    }

    pub fn signed_manifest(&self) -> &SignedManifest {
        &self.manifest
    }

    /// Met à jour santé et capacités de tous les membres (`ping` + extensions).
    pub async fn refresh_health(&self) {
        let mut members = self.members.write().await;
        self.health.refresh(&mut members).await;
    }
}
