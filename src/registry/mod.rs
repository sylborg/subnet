//! Brique 2 — Registre du cluster.
//!
//! Manifeste signé (membres, endpoints, capacités, mode de transport),
//! capacités découvertes via `getOpenSubsonicExtensions`, santé via `ping`.

pub mod health;
pub mod manifest;
pub mod member;

use std::collections::HashMap;

use ed25519_dalek::SigningKey;
use tokio::sync::RwLock;

use crate::client::models::OpenSubsonicExtension;
use crate::config::Config;
use crate::domain::MemberId;
use crate::error::Result;

use health::HealthMonitor;
use manifest::SignedManifest;
use member::Member;

pub struct Registry {
    members: RwLock<HashMap<MemberId, Member>>,
    manifest: SignedManifest,
    health: HealthMonitor,
}

impl Registry {
    pub fn from_config(config: &Config, signing_key: &SigningKey) -> Result<Self> {
        let timeout = std::time::Duration::from_secs(config.member_request_timeout_secs);
        let members = config
            .members
            .iter()
            .map(|m| (MemberId(m.id.clone()), Member::from_config(m, timeout)))
            .collect();
        let manifest = SignedManifest::from_config(config, signing_key)?;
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
