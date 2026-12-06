//! Chargement et validation de la configuration TOML.

use std::path::Path;

use serde::Deserialize;

use crate::error::{Error, Result};
use crate::registry::member::Transport;

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// Adresse d'écoute de la facade OpenSubsonic.
    pub listen_addr: String,
    /// URL SQLite de l'index global (créée si absente).
    pub database_url: String,
    /// Clé privée ed25519 du manifeste, préfixée `hex:` (32 octets).
    pub manifest_signing_key: String,
    /// Secret HMAC des jetons de redirection, préfixé `hex:`.
    pub stream_token_secret: String,
    /// TTL des jetons de redirection signés (secondes).
    pub stream_token_ttl_secs: u64,
    /// Intervalle des scans périodiques des membres (secondes).
    pub scan_interval_secs: u64,
    /// v1 : l'imbrication de clusters est interdite (profondeur 1).
    #[serde(default)]
    pub allow_nested: bool,
    /// Membres du cluster (feuilles).
    pub members: Vec<MemberConfig>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MemberConfig {
    pub id: String,
    pub url: String,
    /// `direct` (302 signée) ou `relay` (flux via le Hub, ex. NAT).
    pub transport: Transport,
    /// Compte de service exposé par le membre au Hub.
    pub service_user: String,
    pub api_key: String,
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| Error::Config(format!("lecture de {}: {e}", path.display())))?;
        let config: Config = toml::from_str(&raw)
            .map_err(|e| Error::Config(format!("parsing de {}: {e}", path.display())))?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        if self.allow_nested {
            return Err(Error::Config(
                "allow_nested=true est interdit en v1 (déploiement profondeur 1)".into(),
            ));
        }
        if self.members.is_empty() {
            return Err(Error::Config("aucun membre déclaré".into()));
        }
        Ok(())
    }

    /// Clé ed25519 de signature du manifeste (32 octets).
    pub fn signing_key_bytes(&self) -> Result<[u8; 32]> {
        let hex_str = self
            .manifest_signing_key
            .strip_prefix("hex:")
            .ok_or_else(|| {
                Error::Config("manifest_signing_key doit commencer par 'hex:'".into())
            })?;
        let bytes = hex::decode(hex_str)
            .map_err(|e| Error::Config(format!("clé de signature invalide: {e}")))?;
        bytes
            .try_into()
            .map_err(|_| Error::Config("la clé ed25519 fait exactement 32 octets".into()))
    }

    /// Secret HMAC des jetons de flux.
    pub fn stream_secret_bytes(&self) -> Result<Vec<u8>> {
        let hex_str = self
            .stream_token_secret
            .strip_prefix("hex:")
            .ok_or_else(|| Error::Config("stream_token_secret doit commencer par 'hex:'".into()))?;
        hex::decode(hex_str).map_err(|e| Error::Config(format!("secret de jeton invalide: {e}")))
    }
}
