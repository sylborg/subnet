//! Relais de flux via le Hub (membre derrière NAT / non joignable).

use crate::domain::LocalId;
use crate::error::Result;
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

    /// Récupère le flux sur le membre via son compte de service,
    /// en passant par le client OpenSubsonic typé (auth apiKey).
    pub async fn fetch(
        &self,
        member: &Member,
        content: &LocalId,
        range: Option<&str>,
    ) -> Result<reqwest::Response> {
        Ok(member.client().stream(&content.0, range).await?)
    }
}
