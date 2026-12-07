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

/// Validation anti-SSRF de l'URL d'un membre (issue #37) :
/// - `https://` accepté (tout hôte), sauf IP link-local / non spécifiée /
///   multicast (métadonnées cloud 169.254.169.254 incluse) ;
/// - `http://` toléré **uniquement en local** (loopback, IP privée RFC1918,
///   `*.local`/`*.lan`/`*.home.arpa`, hostname simple) — jamais vers un hôte
///   public en clair ;
/// - tout autre schéma refusé.
///
/// Note : cette validation porte sur la forme littérale de l'URL. Un nom de
/// domaine local peut théoriquement résoudre vers une IP interne (rebinding
/// DNS) : hors scope v1, le client Hub ne suit de toute façon aucune
/// redirection (voir `OpenSubsonicClient`).
fn validate_member_url(url: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|e| Error::Config(format!("url invalide '{url}': {e}")))?;
    if let Some(host) = parsed.host_str() {
        if let Some(ip) = host_ip(host) {
            if ip_is_forbidden(ip) {
                return Err(Error::Config(format!(
                    "adresse {ip} refusée (link-local/multicast/non spécifiée)"
                )));
            }
        }
    }
    match parsed.scheme() {
        "https" => Ok(()),
        "http" => match parsed.host_str() {
            Some(host) if is_local_host(host) => Ok(()),
            _ => Err(Error::Config(format!(
                "url '{url}' : http accepté uniquement vers une cible locale (loopback, IP privée, .local/.lan) — https requis sinon"
            ))),
        },
        other => Err(Error::Config(format!(
            "url '{url}' : schéma '{other}' refusé (https, ou http en local)"
        ))),
    }
}

/// Hôte considéré comme local : IP loopback/privée, `localhost`, suffixes
/// mDNS/locaux, ou hostname simple (sans point).
/// Parse un hôte littéral en IP (les IPv6 ont des crochets dans l'URL).
fn host_ip(host: &str) -> Option<std::net::IpAddr> {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .ok()
}

fn is_local_host(host: &str) -> bool {
    if let Some(ip) = host_ip(host) {
        return ip_is_local(ip);
    }
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".lan")
        || h.ends_with(".home.arpa")
        || !h.contains('.')
}

/// IP jamais autorisée comme cible d'un membre (métadonnées cloud, etc.).
fn ip_is_forbidden(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v) => v.is_link_local() || v.is_unspecified() || v.is_multicast(),
        IpAddr::V6(v) => v.is_unicast_link_local() || v.is_unspecified() || v.is_multicast(),
    }
}

/// IP considérée comme locale (loopback ou privée RFC1918 / ULA fc00::/7).
fn ip_is_local(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v) => v.is_loopback() || v.is_private(),
        // Ipv6Addr n'a pas is_private : ULA = fc00::/7 (premier segment & 0xfe00 == 0xfc00).
        IpAddr::V6(v) => v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00,
    }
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
            validate_member_url(&m.url)
                .map_err(|e| Error::Config(format!("membre '{}' : {e}", m.id)))?;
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
