//! Décision de routage du flux : 302 signée (direct) ou relais via le Hub.

use std::sync::Arc;
use std::time::Duration;

use time::OffsetDateTime;

use crate::domain::ComposedId;
use crate::error::{Error, Result};
use crate::identity::HubUser;
use crate::registry::member::Transport;
use crate::registry::Registry;

use super::relay::Relay;
use super::token::StreamToken;

#[derive(Debug)]
pub enum StreamDecision {
    /// Redirection 302 signée vers le membre (joignable).
    RedirectSigned { url: String },
    /// Flux relayé via le Hub.
    Relay,
}

pub struct StreamRouter {
    registry: Arc<Registry>,
    relay: Relay,
    secret: Vec<u8>,
    ttl: Duration,
}

impl StreamRouter {
    pub fn new(registry: Arc<Registry>, secret: Vec<u8>, ttl: Duration) -> Self {
        Self {
            registry,
            relay: Relay::new(),
            secret,
            ttl,
        }
    }

    /// Choisit le mode de transport selon le membre et la requête.
    pub async fn resolve(&self, id: &ComposedId, user: &HubUser) -> Result<StreamDecision> {
        let member = self
            .registry
            .get(&id.member)
            .await
            .ok_or_else(|| Error::UnknownMember(id.member.to_string()))?;
        match member.transport {
            Transport::Direct => {
                // 302 signée : l'URL embarque l'auth du **compte de service**
                // du membre en query (token legacy u/s/t pour un Subsonic pur,
                // apiKey pour un membre OpenSubsonic) — jamais les credentials
                // de l'utilisateur final — plus le jeton HMAC du Hub (TTL
                // court, scope contenu+utilisateur), ignoré par une feuille.
                let token = StreamToken {
                    member: id.member.clone(),
                    content_id: id.local.clone(),
                    user: user.clone(),
                    exp: OffsetDateTime::now_utc()
                        + time::Duration::seconds(self.ttl.as_secs() as i64),
                };
                let signed = token.sign(&self.secret);
                let client = member.client();
                let mut url = client.stream_url(&id.local.0)?;
                url.push_str(&format!("&subnetToken={signed}"));
                Ok(StreamDecision::RedirectSigned { url })
            }
            Transport::Relay => Ok(StreamDecision::Relay),
        }
    }

    /// Relais : récupère le flux sur le membre et le stream vers le client.
    pub async fn relay(&self, id: &ComposedId, range: Option<&str>) -> Result<reqwest::Response> {
        let member = self
            .registry
            .get(&id.member)
            .await
            .ok_or_else(|| Error::UnknownMember(id.member.to_string()))?;
        self.relay.fetch(&member, &id.local, range).await
    }
}
