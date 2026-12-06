//! Membre du cluster (feuille) : endpoint, transport, compte de service.

use serde::{Deserialize, Serialize};

use crate::client::auth::Auth;
use crate::client::OpenSubsonicClient;
use crate::config::MemberConfig;
use crate::domain::MemberId;

/// Mode de transport du flux audio vers ce membre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    /// Membre joignable : redirection 302 signée vers son endpoint.
    Direct,
    /// Membre non exposé (NAT) : flux relayé via le Hub.
    Relay,
}

#[derive(Debug, Clone)]
pub struct Member {
    pub id: MemberId,
    pub url: String,
    pub transport: Transport,
    /// Compte de service exposé par le membre (périmètre réduit).
    pub service_user: String,
    pub api_key: String,
    /// Extensions OpenSubsonic annoncées (`getOpenSubsonicExtensions`).
    pub capabilities: Vec<String>,
    pub healthy: bool,
}

impl Member {
    pub fn from_config(cfg: &MemberConfig) -> Self {
        Self {
            id: MemberId(cfg.id.clone()),
            url: cfg.url.trim_end_matches('/').to_string(),
            transport: cfg.transport,
            service_user: cfg.service_user.clone(),
            api_key: cfg.api_key.clone(),
            capabilities: Vec::new(),
            healthy: false,
        }
    }

    /// Client OpenSubsonic typé vers ce membre (auth apiKey du compte de service).
    pub fn client(&self) -> OpenSubsonicClient {
        OpenSubsonicClient::new(self.url.clone(), Auth::api_key(self.api_key.clone()))
    }
}
