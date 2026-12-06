//! Types du domaine : identifiants composés avec provenance (`membre.idLocal`).

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Identifiant d'un membre du cluster (clé dans le manifeste).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MemberId(pub String);

/// Identifiant local d'une ressource sur un membre (ex. id Subsonic natif).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LocalId(pub String);

/// `musicBrainzId` : pivot de réconciliation entre instances.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MusicBrainzId(pub String);

/// ID composé avec provenance : `membre.idLocal`
/// (extensible à des chaînes plus longues pour la profondeur > 1).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComposedId {
    pub member: MemberId,
    pub local: LocalId,
}

impl ComposedId {
    pub fn new(member: MemberId, local: LocalId) -> Self {
        Self { member, local }
    }
}

impl fmt::Display for ComposedId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.member, self.local)
    }
}

impl FromStr for ComposedId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (member, local) = s
            .split_once('.')
            .ok_or_else(|| format!("id composé attendu '<membre>.<idLocal>', reçu '{s}'"))?;
        if member.is_empty() || local.is_empty() {
            return Err(format!("id composé incomplet '{s}'"));
        }
        Ok(Self::new(MemberId(member.to_string()), LocalId(local.to_string())))
    }
}

macro_rules! id_display {
    ($t:ty) => {
        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}
id_display!(MemberId);
id_display!(LocalId);
id_display!(MusicBrainzId);
