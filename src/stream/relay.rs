//! Relais de flux via le Hub (membre derrière NAT / non joignable).

use reqwest::Client;

use crate::domain::LocalId;
use crate::error::Result;
use crate::registry::member::Member;

pub struct Relay {
    client: Client,
}

impl Relay {
    pub fn new() -> Self {
        Self {
            client: Client::new(),
        }
    }

    /// Récupère le flux sur le membre via son compte de service
    /// (auth machine-à-machine OpenSubsonic, `apiKeyAuthentication`).
    pub async fn fetch(
        &self,
        member: &Member,
        content: &LocalId,
        range: Option<&str>,
    ) -> Result<reqwest::Response> {
        let url = format!("{}/rest/stream/{}", member.url, content);
        let mut req = self
            .client
            .get(url)
            .query(&[
                ("u", member.service_user.as_str()),
                ("v", "1.16.1"),
                ("c", "subnet"),
                ("f", "json"),
            ])
            .header("x-open-subsonic-api-key", &member.api_key);
        if let Some(range) = range {
            req = req.header(reqwest::header::RANGE, range);
        }
        Ok(req.send().await?)
    }
}
