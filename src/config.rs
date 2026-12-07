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
    /// Timeout d'une requête vers un membre (secondes). 120 s par défaut :
    /// un NAS derrière un reverse proxy ou en plein rescan de sa bibliothèque
    /// peut mettre plus de 60 s à répondre (504 du proxy à 60 s sinon).
    #[serde(default = "default_member_request_timeout_secs")]
    pub member_request_timeout_secs: u64,
    /// v1 : l'imbrication de clusters est interdite (profondeur 1).
    #[serde(default)]
    pub allow_nested: bool,
    /// Utilisateurs du Hub autorisés à appeler la facade (clients finaux).
    #[serde(default)]
    pub users: Vec<UserConfig>,
    /// Membres du cluster (feuilles).
    pub members: Vec<MemberConfig>,
}

/// Utilisateur du Hub (client final), authentifié côté facade par token
/// legacy `u`/`s`/`t` (mot de passe) ou par `apiKey` (extension OpenSubsonic).
#[derive(Debug, Clone, Deserialize)]
pub struct UserConfig {
    pub name: String,
    /// Mot de passe : auth token legacy `t = md5hex(password + s)`.
    #[serde(default)]
    pub password: Option<String>,
    /// apiKey OpenSubsonic (alternative au mot de passe).
    #[serde(default)]
    pub api_key: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct MemberConfig {
    pub id: String,
    pub url: String,
    /// `direct` (302 signée) ou `relay` (flux via le Hub, ex. NAT).
    pub transport: Transport,
    /// Compte de service exposé par le membre au Hub.
    pub service_user: String,
    /// Extension OpenSubsonic `apiKeyAuthentication` (membres OpenSubsonic :
    /// Navidrome, Gonic récent…). Absente d'un Subsonic pur : laisser vide.
    #[serde(default)]
    pub api_key: Option<String>,
    /// Mot de passe du compte de service → auth token legacy (`u`/`s`/`t`),
    /// seule auth comprise par un serveur Subsonic pur (noyau 1.13+).
    /// Au moins un des deux (`api_key`, `password`) est requis.
    #[serde(default)]
    pub password: Option<String>,
}

fn default_member_request_timeout_secs() -> u64 {
    120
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
        if self.users.is_empty() {
            return Err(Error::Config(
                "aucun utilisateur déclaré (section [[users]] requise : la facade exige une auth)"
                    .into(),
            ));
        }
        let mut user_names = std::collections::HashSet::new();
        for u in &self.users {
            // Le nom d'utilisateur entre dans le payload du jeton HMAC scopé
            // utilisateur (séparateur '.') : un '.' casserait le parsage (C5).
            if u.name.trim().is_empty() || u.name.contains('.') || u.name.contains(' ') {
                return Err(Error::Config(format!(
                    "nom d'utilisateur '{}' invalide : non vide, sans '.' ni espace",
                    u.name
                )));
            }
            if !user_names.insert(u.name.clone()) {
                return Err(Error::Config(format!(
                    "utilisateur '{}' déclaré en double",
                    u.name
                )));
            }
            let has_key = u.api_key.as_deref().is_some_and(|k| !k.is_empty());
            let has_pass = u.password.as_deref().is_some_and(|p| !p.is_empty());
            if !has_key && !has_pass {
                return Err(Error::Config(format!(
                    "utilisateur '{}' : au moins un credential requis (password ou api_key)",
                    u.name
                )));
            }
        }
        if self.members.is_empty() {
            return Err(Error::Config("aucun membre déclaré".into()));
        }
        let mut ids = std::collections::HashSet::new();
        for m in &self.members {
            let id = crate::domain::MemberId(m.id.clone());
            if !id.is_valid_segment() {
                return Err(Error::Config(format!(
                    "id de membre '{}' invalide : segment non vide, sans '.' ni espace",
                    m.id
                )));
            }
            if !ids.insert(m.id.clone()) {
                return Err(Error::Config(format!("id de membre '{}' en double", m.id)));
            }
            if m.url.trim().is_empty() {
                return Err(Error::Config(format!("url vide pour le membre '{}'", m.id)));
            }
            if m.service_user.trim().is_empty() {
                return Err(Error::Config(format!(
                    "service_user vide pour le membre '{}'",
                    m.id
                )));
            }
            let has_key = m.api_key.as_deref().is_some_and(|k| !k.is_empty());
            let has_pass = m.password.as_deref().is_some_and(|p| !p.is_empty());
            if !has_key && !has_pass {
                return Err(Error::Config(format!(
                    "membre '{}' : au moins un credential requis (api_key ou password du compte de service)",
                    m.id
                )));
            }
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
