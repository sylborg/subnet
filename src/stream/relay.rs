//! Relais de flux via le Hub (membre derrière NAT / non joignable).

use crate::domain::LocalId;
use crate::error::{Error, Result};
use crate::registry::member::Member;

pub struct Relay;

impl Default for Relay {
    fn default() -> Self {
        Self::new()
    }
}

impl Relay {
    pub fn new() -> Self {
        Self
    }

    /// Récupère le flux audio sur le membre via son compte de service,
    /// en passant par le client OpenSubsonic typé (auth apiKey).
    /// `extra` : paramètres de lecture/transcodage (`maxBitRate`, `format`…)
    /// forwardés tels quels au membre.
    pub async fn fetch(
        &self,
        member: &Member,
        content: &LocalId,
        range: Option<&str>,
        extra: &[(&str, String)],
    ) -> Result<reqwest::Response> {
        let client = member.stream_client();
        let resp = tokio::time::timeout(
            member.request_timeout,
            client.stream_with(&content.0, extra, range),
        )
        .await
        .map_err(|_| Error::MemberTimeout)??;
        // **Métrique stream** (issue #22 / F1) : flux relayé, statut HTTP du
        // membre (pas le contenu du flux).
        tracing::info!(metric = "stream.relay", member = %member.id, content = %content.0, status = resp.status().as_u16(), "flux relayé via le Hub");
        Ok(resp)
    }

    /// Récupère une pochette (`getCoverArt`) sur le membre en relais
    /// (issue #16 / D4).
    pub async fn fetch_cover_art(
        &self,
        member: &Member,
        content: &LocalId,
        size: Option<u32>,
    ) -> Result<reqwest::Response> {
        let mut extra: Vec<(&str, String)> = vec![("id", content.0.clone())];
        if let Some(size) = size {
            extra.push(("size", size.to_string()));
        }
        Ok(member
            .client()
            .fetch_binary("getCoverArt", &extra, None)
            .await?)
    }
}
