//! Manifeste de cluster v1 — JSON versionné, signé HMAC-SHA256 (issue #5, B1).
//!
//! Les membres du cluster (URL, credential, transport, contact) sont déclarés
//! dans un fichier JSON externe, versionné et signé, chargé et vérifié au
//! démarrage du Hub :
//!
//! ```json
//! {
//!   "manifest": {
//!     "version": 1,
//!     "cluster": "famille",
//!     "allow_nested": false,
//!     "members": [
//!       {
//!         "id": "navidrome-maison",
//!         "url": "https://nd.example.tld",
//!         "transport": "direct",
//!         "service_user": "subnet",
//!         "contact": "alice@example.tld",
//!         "credential": { "type": "api_key", "env": "SUBNET_MEMBER_NAVIDROME_API_KEY" }
//!       }
//!     ]
//!   },
//!   "signature": "hex:<hmac-sha256(secret, json(manifest))>"
//! }
//! ```
//!
//! - **Schéma versionné, validation stricte** : champ `version` obligatoire
//!   (seule la v1 est acceptée, rejet explicite sinon), `deny_unknown_fields`
//!   sur toutes les structures, règles de domaine contrôlées à la validation.
//! - **Signature vérifiée au chargement** : HMAC-SHA256 sur le JSON sérialisé
//!   du corps, comparaison en temps constant ; un manifeste non signé ou à
//!   signature invalide est **intégralement rejeté** (invariant §2) — la
//!   signature est vérifiée avant toute validation sémantique.
//! - **Aucun credential en clair** : `credential` est obligatoirement une
//!   référence `env:NOM_DE_VARIABLE` résolue au chargement ; le schéma ne
//!   permet aucune valeur en clair, donc aucun secret dans le dépôt.

use std::path::Path;

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::accounts::Secrets;
use crate::domain::MemberId;
use crate::error::{Error, Result};

use super::member::{validate_member_url, Transport};

/// Version de schéma du manifeste actuellement supportée.
pub const MANIFEST_VERSION: u32 = 1;

/// Longueur minimale du secret HMAC (octets) : 128 bits.
pub const MIN_SECRET_LEN: usize = 16;

type HmacSha256 = Hmac<Sha256>;

/// Corps du manifeste (partie signée) : versionné, déclare les membres.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestBody {
    /// Version du schéma — seule la v1 est supportée (rejet explicite sinon).
    pub version: u32,
    /// Nom du cluster.
    pub cluster: String,
    /// v1 : l'imbrication de clusters est interdite (profondeur 1,
    /// invariant §2) — toute valeur `true` est rejetée au chargement.
    #[serde(default)]
    pub allow_nested: bool,
    /// Membres du cluster (feuilles), non vide.
    pub members: Vec<ManifestMember>,
}

/// Membre déclaré dans le manifeste (feuille).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestMember {
    /// Identifiant du membre (segment valide : non vide, sans '.' ni espace).
    pub id: String,
    /// Endpoint racine du serveur membre (validé anti-SSRF, issue #37).
    pub url: String,
    /// `direct` (302 signée) ou `relay` (flux via le Hub, ex. NAT).
    pub transport: Transport,
    /// Compte de service exposé par le membre au Hub (pas un secret).
    pub service_user: String,
    /// Contact humain du membre (optionnel).
    #[serde(default)]
    pub contact: Option<String>,
    /// Référence de credential : **jamais de secret en clair** — la valeur
    /// est lue dans la variable d'environnement `env` au chargement.
    pub credential: CredentialRef,
    /// Token d'authentification du `POST /notify` (issue #8, B4) : permet au
    /// membre de signaler au Hub qu'un scan a eu lieu. Optionnel ; lui aussi
    /// **jamais en clair**, résolu depuis `env` au chargement.
    #[serde(default)]
    pub notify: Option<NotifyRef>,
}

/// Référence de token de notification `POST /notify` vers l'environnement
/// (aucune valeur en clair possible dans le schéma).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NotifyRef {
    /// Variable d'environnement contenant le token partagé membre ↔ Hub.
    pub env: String,
}

/// Référence de credential vers l'environnement (aucune valeur en clair
/// possible dans le schéma).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CredentialRef {
    /// apiKey OpenSubsonic (extension `apiKeyAuthentication`).
    ApiKey { env: String },
    /// Mot de passe du compte de service (auth token legacy `u`/`s`/`t`,
    /// seule auth d'un Subsonic pur 1.13+).
    Password { env: String },
}

/// Credential résolu depuis l'environnement (secret — `Debug` masqué,
/// invariant §3 : jamais de secret dans les logs).
#[derive(Clone)]
pub enum Credential {
    ApiKey(String),
    Password(String),
}

impl Credential {
    /// Auth client correspondante : apiKey telle quelle (OpenSubsonic), sinon
    /// token legacy calculé depuis le mot de passe de `user` (seule auth d'un
    /// Subsonic pur).
    pub fn auth(&self, user: &str) -> crate::client::auth::Auth {
        use crate::client::auth::Auth;
        match self {
            Credential::ApiKey(k) => Auth::api_key(k),
            Credential::Password(p) => Auth::token(user, p),
        }
    }
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credential::ApiKey(_) => f.write_str("ApiKey(<secret>)"),
            Credential::Password(_) => f.write_str("Password(<secret>)"),
        }
    }
}

/// Membre du manifeste + ses secrets résolus (credential Hub→membre,
/// token de notification membre→Hub pour `/notify`, issue #8).
#[derive(Debug, Clone)]
pub struct ResolvedMember {
    pub def: ManifestMember,
    pub credential: Credential,
    /// Token `POST /notify` résolu depuis l'env (None si le membre n'en déclare pas).
    pub notify_token: Option<String>,
}

/// Enveloppe signée du manifeste : corps + signature HMAC-SHA256 hex.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedManifest {
    pub manifest: ManifestBody,
    /// Signature HMAC-SHA256 hex du JSON sérialisé de `manifest`, préfixée `hex:`.
    pub signature: String,
}

/// JSON canonique signé : sérialisation déterministe du corps (serde_json
/// préserve l'ordre des champs de la struct).
fn canonical_bytes(body: &ManifestBody) -> Result<Vec<u8>> {
    serde_json::to_vec(body).map_err(|e| Error::Config(format!("manifeste non sérialisable: {e}")))
}

/// Normalise et vérifie un secret HMAC (`hex:` optionnel, ≥ 16 octets).
pub fn normalize_secret(secret: &[u8]) -> Result<()> {
    if secret.len() < MIN_SECRET_LEN {
        return Err(Error::Config(format!(
            "secret HMAC du manifeste trop court : {} octets (min {MIN_SECRET_LEN})",
            secret.len()
        )));
    }
    Ok(())
}

fn mac(secret: &[u8]) -> Result<HmacSha256> {
    normalize_secret(secret)?;
    HmacSha256::new_from_slice(secret)
        .map_err(|e| Error::Config(format!("secret HMAC invalide: {e}")))
}

impl CredentialRef {
    /// Nom de la variable d'environnement référencée.
    pub fn env_var(&self) -> &str {
        match self {
            CredentialRef::ApiKey { env } | CredentialRef::Password { env } => env,
        }
    }

    /// Résout le credential depuis l'environnement. La valeur n'est jamais
    /// logguée ; une variable absente ou vide est une erreur de config.
    pub fn resolve(&self, member_id: &str) -> Result<Credential> {
        self.resolve_with(member_id, &Secrets::new())
    }

    /// Idem, `secrets` (accès enregistrés dans `/admin`, ADR 0014) passant
    /// avant l'environnement.
    pub fn resolve_with(&self, member_id: &str, secrets: &Secrets) -> Result<Credential> {
        let var = self.env_var();
        let known = secrets.get(var).cloned();
        let value = known.or_else(|| std::env::var(var).ok()).ok_or_else(|| {
            Error::Config(format!(
                "membre '{member_id}' : variable d'environnement '{var}' absente (credential non fourni)"
            ))
        })?;
        if value.is_empty() {
            return Err(Error::Config(format!(
                "membre '{member_id}' : variable d'environnement '{var}' vide"
            )));
        }
        Ok(match self {
            CredentialRef::ApiKey { .. } => Credential::ApiKey(value),
            CredentialRef::Password { .. } => Credential::Password(value),
        })
    }
}

impl NotifyRef {
    /// Résout le token depuis l'environnement (mêmes règles que les
    /// credentials : variable requise, non vide, jamais logguée).
    pub fn resolve(&self, member_id: &str) -> Result<String> {
        let var = &self.env;
        let value = std::env::var(var).map_err(|_| {
            Error::Config(format!(
                "membre '{member_id}' : variable d'environnement '{var}' absente (token /notify non fourni)"
            ))
        })?;
        if value.is_empty() {
            return Err(Error::Config(format!(
                "membre '{member_id}' : variable d'environnement '{var}' vide"
            )));
        }
        Ok(value)
    }
}

impl ManifestBody {
    /// Validation stricte du schéma et des règles de domaine (hors signature).
    pub fn validate(&self) -> Result<()> {
        if self.version != MANIFEST_VERSION {
            return Err(Error::Config(format!(
                "version de manifeste {} non supportée (attendu : {MANIFEST_VERSION})",
                self.version
            )));
        }
        if self.cluster.trim().is_empty() {
            return Err(Error::Config("champ 'cluster' vide".into()));
        }
        if self.allow_nested {
            return Err(Error::Config(
                "allow_nested=true est interdit en v1 (déploiement profondeur 1)".into(),
            ));
        }
        if self.members.is_empty() {
            return Err(Error::Config(
                "aucun membre déclaré dans le manifeste".into(),
            ));
        }
        let mut ids = std::collections::HashSet::new();
        for m in &self.members {
            let id = MemberId(m.id.clone());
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
            // Issue #58 (SEC-N5, décision de revue 2026-12-13) : le mode
            // `direct` (302 signée vers le membre) est **refusé au chargement**
            // tant qu'aucun membre ne sait vérifier le jeton HMAC signé côté
            // membre — l'URL de la 302 embarquerait sinon le credential du
            // compte de service (jeton perpétuel, invariants §2/§3). En v1,
            // tout le flux passe par relais via le Hub : `transport = "relay"`.
            if m.transport == Transport::Direct {
                return Err(Error::Config(format!(
                    "membre '{}' : transport \"direct\" refusé en v1 (issue #58 / SEC-N5) — aucun membre ne vérifie le jeton HMAC côté membre, une 302 exposerait le credential du compte de service ; utiliser \"relay\" (flux relayé via le Hub)",
                    m.id
                )));
            }
            if let Some(contact) = &m.contact {
                if contact.trim().is_empty() {
                    return Err(Error::Config(format!(
                        "contact vide pour le membre '{}' (champ optionnel : l'omettre plutôt que le vider)",
                        m.id
                    )));
                }
            }
            let env = m.credential.env_var();
            if env.trim().is_empty() || env.contains(['=', ' ', '\t']) {
                return Err(Error::Config(format!(
                    "membre '{}' : nom de variable d'environnement '{env}' invalide",
                    m.id
                )));
            }
            if let Some(notify) = &m.notify {
                let env = &notify.env;
                if env.trim().is_empty() || env.contains(['=', ' ', '\t']) {
                    return Err(Error::Config(format!(
                        "membre '{}' : nom de variable d'environnement '{env}' invalide (notify)",
                        m.id
                    )));
                }
            }
        }
        Ok(())
    }
}

impl SignedManifest {
    /// Signe un corps de manifeste (HMAC-SHA256 hex, préfixé `hex:`).
    pub fn sign(body: &ManifestBody, secret: &[u8]) -> Result<Self> {
        let bytes = canonical_bytes(body)?;
        let mut mac = mac(secret)?;
        mac.update(&bytes);
        Ok(Self {
            manifest: body.clone(),
            signature: format!("hex:{}", hex::encode(mac.finalize().into_bytes())),
        })
    }

    /// Vérifie la signature HMAC (comparaison en temps constant via `Mac::verify`).
    pub fn verify(&self, secret: &[u8]) -> Result<()> {
        let bytes = canonical_bytes(&self.manifest)?;
        let raw = self.signature.strip_prefix("hex:").ok_or_else(|| {
            Error::Config("signature absente ou mal préfixée (attendu 'hex:')".into())
        })?;
        let raw =
            hex::decode(raw).map_err(|e| Error::Config(format!("signature non décodable: {e}")))?;
        let mut mac = mac(secret)?;
        mac.update(&bytes);
        mac.verify_slice(&raw)
            .map_err(|_| Error::Config("signature de manifeste invalide".into()))
    }

    /// Charge un manifeste depuis un fichier : parsing strict → vérification
    /// de la signature → validation du schéma. **Refus intégral** si invalide
    /// (invariant §2 : aucun membre n'est chargé « à titre indicatif »).
    /// Signe `body` et remplace le fichier de façon atomique ; la version
    /// précédente est gardée en `.bak`.
    pub fn save(body: &ManifestBody, path: &Path, secret: &[u8]) -> Result<()> {
        let signed = Self::sign(body, secret)?;
        let json = serde_json::to_string_pretty(&signed)
            .map_err(|e| Error::Config(format!("sérialisation du manifeste: {e}")))?;
        let sibling = |suffix: &str| {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            std::path::PathBuf::from(name)
        };
        let tmp = sibling(".tmp");
        std::fs::write(&tmp, json)?;
        if path.exists() {
            std::fs::copy(path, sibling(".bak"))?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn load(path: &Path, secret: &[u8]) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| Error::Config(format!("lecture du manifeste {}: {e}", path.display())))?;
        let signed: SignedManifest = serde_json::from_str(&raw).map_err(|e| {
            Error::Config(format!(
                "manifeste {} non conforme au schéma: {e}",
                path.display()
            ))
        })?;
        // Signature d'abord : aucune interprétation d'un manifeste non signé.
        signed.verify(secret)?;
        signed.manifest.validate()?;
        Ok(signed)
    }

    /// Résout les credentials (et tokens `/notify`, issue #8) de tous les
    /// membres depuis l'environnement.
    pub fn resolve_members(&self) -> Result<Vec<ResolvedMember>> {
        self.resolve_members_with(&Secrets::new())
    }

    /// Idem, avec les accès enregistrés dans `/admin` (ADR 0014).
    pub fn resolve_members_with(&self, secrets: &Secrets) -> Result<Vec<ResolvedMember>> {
        self.manifest
            .members
            .iter()
            .map(|m| {
                Ok(ResolvedMember {
                    def: m.clone(),
                    credential: m.credential.resolve_with(&m.id, secrets)?,
                    notify_token: match &m.notify {
                        Some(n) => Some(n.resolve(&m.id)?),
                        None => None,
                    },
                })
            })
            .collect()
    }
}
