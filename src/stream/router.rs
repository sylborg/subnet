//! Routage du flux : **relais via le Hub en v1** (issue #58 / SEC-N5).
//!
//! Décision de revue (2026-12-13, ADR 0003 / architecture.md §2.4 révisé) :
//! tant qu'aucun membre ne sait vérifier le jeton HMAC signé côté membre, le
//! mode `direct` (302 vers le membre) est **refusé au chargement du manifeste**
//! — une telle URL embarquerait le credential du compte de service (jeton
//! perpétuel, interdit par les invariants §2/§3). Tout le flux audio et les
//! pochettes passent donc par le Hub, qui s'authentifie auprès du membre avec
//! le compte de service. La 302 signée (`token::StreamToken`, livré par
//! l'issue #18) reviendra quand un membre saura vérifier le jeton.

use std::sync::Arc;

use crate::domain::ComposedId;
use crate::error::{Error, Result};
use crate::registry::member::Member;
use crate::registry::Registry;

use super::relay::Relay;

pub struct StreamRouter {
    registry: Arc<Registry>,
    relay: Relay,
}

impl StreamRouter {
    pub fn new(registry: Arc<Registry>) -> Self {
        Self {
            registry,
            relay: Relay::new(),
        }
    }

    /// Membre porteur de `id` ; une bibliothèque désactivée ne sert plus
    /// rien, même à qui connaît l'identifiant (ADR 0009).
    async fn source(&self, id: &ComposedId) -> Result<Member> {
        let member = self
            .registry
            .get(&id.member)
            .await
            .ok_or_else(|| Error::UnknownMember(id.member.to_string()))?;
        if member.disabled {
            return Err(Error::DataNotFound(format!("contenu indisponible : {id}")));
        }
        Ok(member)
    }

    /// Relais : récupère le flux audio sur le membre et le stream vers le
    /// client. `extra` : paramètres de lecture/transcodage (`maxBitRate`,
    /// `format`…) forwardés tels quels au membre — la sémantique de la
    /// requête est préservée (invariant §6).
    pub async fn relay(
        &self,
        id: &ComposedId,
        range: Option<&str>,
        extra: &[(String, String)],
    ) -> Result<reqwest::Response> {
        let member = self.source(id).await?;
        // **Métrique stream** (issue #22 / F1) : décision de route — en v1,
        // toujours relais, aucun jeton émis (302 signée réservée à J3,
        // issue #58 / SEC-N5).
        tracing::info!(metric = "stream.route", member = %member.id, content = %id.local, mode = "relay", token_issued = false, "route de flux");
        let ex: Vec<(&str, String)> = extra.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        self.relay.fetch(&member, &id.local, range, &ex).await
    }

    /// Relais d'une pochette (`getCoverArt`).
    pub async fn relay_cover_art(
        &self,
        id: &ComposedId,
        size: Option<u32>,
    ) -> Result<reqwest::Response> {
        let member = self.source(id).await?;
        self.relay.fetch_cover_art(&member, &id.local, size).await
    }
}
