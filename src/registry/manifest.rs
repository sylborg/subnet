//! Manifeste de cluster signé (ed25519) : membres, endpoints, capacités, transport.

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::config::Config;
use crate::error::{Error, Result};

use super::member::Transport;

/// Manifeste acyclique, profondeur bornée (v1 : `allow_nested: false`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub cluster: String,
    pub allow_nested: bool,
    pub generated_at: OffsetDateTime,
    pub members: Vec<ManifestMember>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestMember {
    pub id: String,
    pub url: String,
    pub transport: Transport,
    pub capabilities: Vec<String>,
    pub contact: Option<String>,
}

/// Manifeste + signature ed25519 hex (sur le JSON sérialisé du manifeste).
#[derive(Debug, Clone, Serialize)]
pub struct SignedManifest {
    pub manifest: Manifest,
    pub signature: String,
}

impl SignedManifest {
    pub fn from_config(config: &Config, key: &SigningKey) -> Result<Self> {
        if config.allow_nested {
            return Err(Error::Config(
                "allow_nested=true interdit en v1 (profondeur 1)".into(),
            ));
        }
        let manifest = Manifest {
            cluster: "subnet".into(),
            allow_nested: false,
            generated_at: OffsetDateTime::now_utc(),
            members: config
                .members
                .iter()
                .map(|m| ManifestMember {
                    id: m.id.clone(),
                    url: m.url.clone(),
                    transport: m.transport,
                    capabilities: Vec::new(),
                    contact: None,
                })
                .collect(),
        };
        Ok(Self::sign(&manifest, key))
    }

    pub fn sign(manifest: &Manifest, key: &SigningKey) -> Self {
        let bytes = serde_json::to_vec(manifest).expect("manifeste sérialisable");
        let signature = key.sign(&bytes);
        Self {
            manifest: manifest.clone(),
            signature: hex::encode(signature.to_bytes()),
        }
    }

    pub fn verify(&self, key: &VerifyingKey) -> Result<()> {
        let bytes = serde_json::to_vec(&self.manifest)
            .map_err(|e| Error::Config(format!("manifeste non sérialisable: {e}")))?;
        let raw = hex::decode(&self.signature)
            .map_err(|e| Error::Config(format!("signature non décodable: {e}")))?;
        let signature = Signature::from_slice(&raw)
            .map_err(|e| Error::Config(format!("signature invalide: {e}")))?;
        key.verify(&bytes, &signature)
            .map_err(|_| Error::Config("signature de manifeste invalide".into()))
    }
}
