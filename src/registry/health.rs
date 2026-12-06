//! Sonde de santé des membres : `ping` + découverte des capacités.

use std::collections::HashMap;

use reqwest::Client;
use serde_json::Value;

use crate::domain::MemberId;

use super::member::Member;

pub struct HealthMonitor {
    client: Client,
}

impl HealthMonitor {
    pub fn new() -> Self {
        Self {
            client: Client::new(),
        }
    }

    /// `ping` Subsonic vers le membre (via son compte de service).
    async fn ping(&self, member: &Member) -> bool {
        let url = format!("{}/rest/ping.view", member.url);
        self.client
            .get(url)
            .query(&[
                ("u", member.service_user.as_str()),
                ("v", "1.16.1"),
                ("c", "subnet"),
                ("f", "json"),
            ])
            .header("x-open-subsonic-api-key", &member.api_key)
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false)
    }

    /// Capacités annoncées via `getOpenSubsonicExtensions`.
    async fn capabilities(&self, member: &Member) -> Vec<String> {
        let url = format!("{}/rest/getOpenSubsonicExtensions.view", member.url);
        let Ok(resp) = self
            .client
            .get(url)
            .query(&[
                ("u", member.service_user.as_str()),
                ("v", "1.16.1"),
                ("c", "subnet"),
                ("f", "json"),
            ])
            .header("x-open-subsonic-api-key", &member.api_key)
            .send()
            .await
        else {
            return Vec::new();
        };
        let Ok(Value::Object(body)) = resp.json::<Value>().await else {
            return Vec::new();
        };
        body["subsonic-response"]["openSubsonicExtensions"]
            .as_array()
            .map(|exts| {
                exts.iter()
                    .filter_map(|e| e["name"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Met à jour `healthy` et `capabilities` de chaque membre.
    pub async fn refresh(&self, members: &mut HashMap<MemberId, Member>) {
        for member in members.values_mut() {
            member.healthy = self.ping(member).await;
            if member.healthy {
                member.capabilities = self.capabilities(member).await;
            }
            tracing::debug!(member = %member.id, healthy = member.healthy, "santé du membre");
        }
    }
}
