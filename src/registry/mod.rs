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
        let members = config
            .members
            .iter()
            .map(|m| (MemberId(m.id.clone()), Member::from_config(m)))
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

    pub async fn get(&self, id: &MemberId) -> Option<Member> {
        self.members.read().await.get(id).cloned()
    }

    /// Capacités agrégées du cluster (union des extensions annoncées par les membres sains).
    pub async fn capabilities(&self) -> Vec<String> {
        let members = self.members.read().await;
        let mut caps: Vec<String> = members
            .values()
            .filter(|m| m.healthy)
            .flat_map(|m| m.capabilities.iter().cloned())
            .collect();
        caps.sort();
        caps.dedup();
        caps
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
