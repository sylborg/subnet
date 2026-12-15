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

    /// 302 signée vers le membre : l'URL embarque l'auth du **compte de
    /// service** du membre en query (token legacy u/s/t pour un Subsonic pur,
    /// apiKey pour un membre OpenSubsonic) — jamais les credentials de
    /// l'utilisateur final — plus le jeton HMAC du Hub (TTL court, scope
    /// contenu+utilisateur), ignoré par une feuille.
    fn redirect_signed(&self, id: &ComposedId, user: &HubUser, mut url: String) -> StreamDecision {
        let token = StreamToken {
            member: id.member.clone(),
            content_id: id.local.clone(),
            user: user.clone(),
            exp: OffsetDateTime::now_utc() + time::Duration::seconds(self.ttl.as_secs() as i64),
        };
        let signed = token.sign(&self.secret);
        url.push_str(&format!("&subnetToken={signed}"));
        StreamDecision::RedirectSigned { url }
    }

    /// Choisit le mode de transport selon le membre et la requête.
    /// `extra` : paramètres de lecture/transcodage du client final
    /// (`maxBitRate`, `format`…) — embarqués dans l'URL signée (direct) ou
    /// forwardés au membre (relais) : la sémantique de la requête est
    /// préservée quel que soit le transport (invariant §6).
    pub async fn resolve(
        &self,
        id: &ComposedId,
        user: &HubUser,
        extra: &[(String, String)],
    ) -> Result<StreamDecision> {
        let member = self
            .registry
            .get(&id.member)
            .await
            .ok_or_else(|| Error::UnknownMember(id.member.to_string()))?;
        match member.transport {
            // Membre `direct` et disponible : 302 signée.
            Transport::Direct if member.is_available() => {
                let ex: Vec<(&str, String)> =
                    extra.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                let url = member.client().stream_url_with(&id.local.0, &ex)?;
                Ok(self.redirect_signed(id, user, url))
            }
            // Membre `relay` (NAT), ou `direct` mais indisponible (sonde KO) :
            // **bascule automatique redirection → relais** (issue #19 / E2),
            // sans intervention client — pas de 302 vers un membre qui ne
            // répond plus. Si le membre est réellement mort, le relais
            // échoue proprement (502) ; si seule la sonde a échoué, le flux
            // passe quand même via le Hub.
            _ => Ok(StreamDecision::Relay),
        }
    }

    /// Pochette (`getCoverArt`, issue #16 / D4) : même routage que le flux
    /// (302 signée si direct, relais sinon), vers le membre retenu.
    pub async fn resolve_cover_art(
        &self,
        id: &ComposedId,
        user: &HubUser,
        size: Option<u32>,
    ) -> Result<StreamDecision> {
        let member = self
            .registry
            .get(&id.member)
            .await
            .ok_or_else(|| Error::UnknownMember(id.member.to_string()))?;
        match member.transport {
            // Même règle que le flux (issue #19 / E2) : `direct` disponible
            // → 302 signée ; sinon bascule en relais.
            Transport::Direct if member.is_available() => {
                let url = member.client().cover_art_url(&id.local.0, size)?;
                Ok(self.redirect_signed(id, user, url))
            }
            _ => Ok(StreamDecision::Relay),
        }
    }

    /// Relais : récupère le flux sur le membre et le stream vers le client.
    /// `extra` : paramètres de lecture/transcodage forwardés au membre.
    pub async fn relay(
        &self,
        id: &ComposedId,
        range: Option<&str>,
        extra: &[(String, String)],
    ) -> Result<reqwest::Response> {
        let member = self
            .registry
            .get(&id.member)
            .await
            .ok_or_else(|| Error::UnknownMember(id.member.to_string()))?;
        let ex: Vec<(&str, String)> = extra.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        self.relay.fetch(&member, &id.local, range, &ex).await
    }

    /// Relais d'une pochette (`getCoverArt`, issue #16 / D4).
    pub async fn relay_cover_art(
        &self,
        id: &ComposedId,
        size: Option<u32>,
    ) -> Result<reqwest::Response> {
        let member = self
            .registry
            .get(&id.member)
            .await
            .ok_or_else(|| Error::UnknownMember(id.member.to_string()))?;
        self.relay.fetch_cover_art(&member, &id.local, size).await
    }
}
