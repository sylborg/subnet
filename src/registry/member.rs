//! Membre du cluster (feuille) : endpoint, transport, compte de service.

use serde::{Deserialize, Serialize};

use crate::client::auth::Auth;
use crate::client::models::OpenSubsonicExtension;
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
    /// Auth du compte de service : apiKey (membre OpenSubsonic) ou token
    /// legacy `u`/`s`/`t` (Subsonic pur, noyau 1.13+ sans extension).
    auth: Auth,
    /// Timeout d'une requête vers ce membre.
    request_timeout: std::time::Duration,
    /// Extensions OpenSubsonic annoncées (`getOpenSubsonicExtensions`).
    pub capabilities: Vec<OpenSubsonicExtension>,
    pub healthy: bool,
}

impl Member {
    pub fn from_config(cfg: &MemberConfig, request_timeout: std::time::Duration) -> Self {
        // apiKey prioritaire si présent (auth machine-à-machine OpenSubsonic) ;
        // sinon token legacy calculé depuis le mot de passe du compte de service
        // (seule auth comprise par un serveur Subsonic pur).
        let auth = match cfg.api_key.as_deref() {
            Some(k) if !k.is_empty() => Auth::api_key(k),
            _ => Auth::token(
                cfg.service_user.clone(),
                cfg.password.clone().unwrap_or_default(),
            ),
        };
        Self {
            id: MemberId(cfg.id.clone()),
            url: cfg.url.trim_end_matches('/').to_string(),
            transport: cfg.transport,
            service_user: cfg.service_user.clone(),
            auth,
            request_timeout,
            capabilities: Vec::new(),
            healthy: false,
        }
    }

    /// Client OpenSubsonic typé vers ce membre (auth du compte de service,
    /// timeout de requête explicite).
    pub fn client(&self) -> OpenSubsonicClient {
        OpenSubsonicClient::with_timeout(self.url.clone(), self.auth.clone(), self.request_timeout)
    }

    /// Le membre annonce-t-il l'extension OpenSubsonic `name` ?
    pub fn supports(&self, name: &str) -> bool {
        self.capabilities.iter().any(|e| e.name == name)
    }
}
