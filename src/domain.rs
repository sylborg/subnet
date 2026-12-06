//! Types du domaine : identifiants composés avec provenance.
//!
//! # Schéma d'encodage des IDs composés (issue #3, ADR `docs/adr/0001`)
//!
//! Tout identifiant sortant du Hub est encodé sous forme composée, avec sa
//! provenance : `<chemin>.<membre>.<idLocal>`, segments joints par le
//! séparateur `.`.
//!
//! - **v1 (profondeur 1, `allowNested: false`)** : `membre.idLocal`
//!   (ex. `navidrome1.tr-42`). Le chemin de provenance est vide.
//! - **multi-niveaux (extensible)** : `hub.agregateur.membre.idLocal`
//!   (ex. `hub.famille.navidrome1.tr-42`). Le chemin liste les nœuds
//!   agrégateurs depuis la racine (Hub) jusqu'au parent du membre.
//!
//! Règles du schéma :
//! - le **dernier segment** est toujours l'`idLocal` sur le membre ;
//! - l'**avant-dernier** est toujours le `membre` propriétaire de la ressource ;
//! - tous les segments précédents forment le chemin de provenance
//!   (Hub, agrégateurs intermédiaires) ;
//! - un segment est une chaîne **non vide, sans `.` et sans espace** (les IDs
//!   natifs Subsonic/OpenSubsonic sont `[A-Za-z0-9_-]+`, donc sans `.` en
//!   pratique) : le parsing se fait depuis la droite et tout segment contenant
//!   `.` est rejeté à la validation ;
//! - un ID composé n'est valable que dans son contexte : jamais d'`idLocal`
//!   « nu » dans les réponses API, les logs ou la base (invariant
//!   `docs/ai/invariants.md` §1). En base, la provenance reste vérifiable :
//!   `member` et `local_id` sont stockés dans des colonnes séparées
//!   (`index_entries`, clé primaire `(member, local_id)`).
//!
//! Les newtypes ([`MemberId`], [`LocalId`], [`MusicBrainzId`], [`ComposedId`])
//! interdisent les `String` brutes à la compilation (invariant §1).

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

/// Erreur de parsing/validation d'un identifiant composé (erreur typée,
/// invariant §7 : pas de `Box<dyn Error>` dans l'API publique).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseComposedIdError {
    #[error("id composé '{0}' : au moins '<membre>.<idLocal>' attendu")]
    TooFewSegments(String),
    #[error("segment d'id invalide '{0}' : vide, ou contient '.' ou un espace")]
    InvalidSegment(String),
}

/// Validité d'un segment du schéma : non vide, sans `.` (séparateur) ni espace.
fn is_valid_segment(s: &str) -> bool {
    !s.is_empty() && !s.contains('.') && !s.chars().any(char::is_whitespace)
}

impl MemberId {
    /// Le segment est-il conforme au schéma d'encodage ?
    pub fn is_valid_segment(&self) -> bool {
        is_valid_segment(&self.0)
    }
}

impl LocalId {
    /// Le segment est-il conforme au schéma d'encodage ?
    pub fn is_valid_segment(&self) -> bool {
        is_valid_segment(&self.0)
    }
}

/// ID composé avec provenance : `[chemin...].membre.idLocal`
/// (extensible à des chaînes plus longues pour la profondeur > 1).
///
/// En v1 (`allowNested: false`, profondeur 1) `prefix` est vide et l'encodage
/// est `membre.idLocal`. Pour la profondeur > 1, `prefix` contient les nœuds
/// depuis la racine : `hub.agregateur.membre.idLocal`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComposedId {
    /// Chemin de provenance (Hub, agrégateurs intermédiaires), vide en v1.
    pub prefix: Vec<MemberId>,
    /// Membre feuille propriétaire de la ressource (avant-dernier segment).
    pub member: MemberId,
    /// Identifiant local sur le membre (dernier segment).
    pub local: LocalId,
}

impl ComposedId {
    /// Construit un ID composé de profondeur 1 : `membre.idLocal`.
    ///
    /// Précondition (contrat) : `member` et `local` sont des segments valides
    /// au sens du schéma (voir module). Toute valeur provenant de l'extérieur
    /// (API, base) doit passer par [`ComposedId::from_str`] /
    /// [`ComposedId::try_new`], qui valident.
    pub fn new(member: MemberId, local: LocalId) -> Self {
        Self {
            prefix: Vec::new(),
            member,
            local,
        }
    }

    /// Construit un ID composé en validant tous les segments.
    pub fn try_new(
        prefix: Vec<MemberId>,
        member: MemberId,
        local: LocalId,
    ) -> Result<Self, ParseComposedIdError> {
        let id = Self {
            prefix,
            member,
            local,
        };
        id.validate()?;
        Ok(id)
    }

    /// Construit depuis un chemin complet `[hub, ..., membre]` + `idLocal`
    /// (le dernier élément du chemin est le membre). Forme multi-niveaux.
    pub fn from_path(path: Vec<MemberId>, local: LocalId) -> Result<Self, ParseComposedIdError> {
        let (member, prefix) = match path.split_last() {
            Some((m, rest)) => (m.clone(), rest.to_vec()),
            None => return Err(ParseComposedIdError::TooFewSegments(local.to_string())),
        };
        Self::try_new(prefix, member, local)
    }

    /// Vérifie que tous les segments respectent le schéma d'encodage.
    pub fn validate(&self) -> Result<(), ParseComposedIdError> {
        for seg in self
            .prefix
            .iter()
            .map(|m| &m.0)
            .chain([&self.member.0, &self.local.0])
        {
            if !is_valid_segment(seg) {
                return Err(ParseComposedIdError::InvalidSegment(seg.clone()));
            }
        }
        Ok(())
    }

    /// Chemin complet des nœuds, de la racine (Hub) au membre.
    pub fn path(&self) -> Vec<&MemberId> {
        self.prefix.iter().chain([&self.member]).collect()
    }

    /// Profondeur de la chaîne de provenance (1 = `membre.idLocal`, v1).
    pub fn depth(&self) -> usize {
        self.prefix.len() + 1
    }
}

impl fmt::Display for ComposedId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for seg in &self.prefix {
            write!(f, "{seg}.")?;
        }
        write!(f, "{}.{}", self.member, self.local)
    }
}

impl FromStr for ComposedId {
    type Err = ParseComposedIdError;

    /// Parsing depuis la droite : dernier segment = `idLocal`,
    /// avant-dernier = `membre`, le reste = chemin de provenance.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let segments: Vec<&str> = s.split('.').collect();
        // Parsing depuis la droite : dernier segment = idLocal,
        // avant-dernier = membre, le reste = chemin de provenance.
        let Some((local, rest)) = segments.split_last() else {
            return Err(ParseComposedIdError::TooFewSegments(s.to_string()));
        };
        let Some((member, prefix)) = rest.split_last() else {
            return Err(ParseComposedIdError::TooFewSegments(s.to_string()));
        };
        if !is_valid_segment(local) {
            return Err(ParseComposedIdError::InvalidSegment((*local).to_string()));
        }
        if !is_valid_segment(member) {
            return Err(ParseComposedIdError::InvalidSegment((*member).to_string()));
        }
        let prefix: Vec<MemberId> = prefix
            .iter()
            .map(|seg| {
                if is_valid_segment(seg) {
                    Ok(MemberId((*seg).to_string()))
                } else {
                    Err(ParseComposedIdError::InvalidSegment((*seg).to_string()))
                }
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            prefix,
            member: MemberId((*member).to_string()),
            local: LocalId((*local).to_string()),
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn membre() -> MemberId {
        MemberId("navidrome1".into())
    }

    fn local() -> LocalId {
        LocalId("tr-42".into())
    }

    #[test]
    fn round_trip_profondeur_1() {
        let id = ComposedId::new(membre(), local());
        let s = id.to_string();
        assert_eq!(s, "navidrome1.tr-42");
        let parsed: ComposedId = s.parse().expect("parse valide");
        assert_eq!(parsed, id);
        assert!(parsed.prefix.is_empty());
        assert_eq!(parsed.member, membre());
        assert_eq!(parsed.local, local());
        assert_eq!(parsed.depth(), 1);
    }

    #[test]
    fn round_trip_multi_niveaux() {
        // hub.agregateur.membre.idLocal : parsing depuis la droite.
        let parsed: ComposedId = "hub.famille.navidrome1.tr-42"
            .parse()
            .expect("parse valide");
        assert_eq!(
            parsed.prefix,
            vec![MemberId("hub".into()), MemberId("famille".into())]
        );
        assert_eq!(parsed.member, membre());
        assert_eq!(parsed.local, local());
        assert_eq!(parsed.depth(), 3);
        assert_eq!(parsed.path().len(), 3);
        // Round-trip : Display produit exactement la chaîne d'origine.
        assert_eq!(parsed.to_string(), "hub.famille.navidrome1.tr-42");
        let reparsed: ComposedId = parsed.to_string().parse().expect("re-parse valide");
        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn from_path_construit_le_multi_niveaux() {
        let id = ComposedId::from_path(
            vec![MemberId("hub".into()), MemberId("famille".into()), membre()],
            local(),
        )
        .expect("chemin valide");
        assert_eq!(id.to_string(), "hub.famille.navidrome1.tr-42");
        assert_eq!(id.depth(), 3);
    }

    #[test]
    fn round_trip_depuis_id_local_vers_compose_et_retour() {
        // Critère issue #3 : round-trip id local <-> id composé.
        let local = LocalId("al-7f3".into());
        let id = ComposedId::new(membre(), local.clone());
        let parsed: ComposedId = id.to_string().parse().expect("parse valide");
        assert_eq!(parsed.local, local);
        assert_eq!(parsed.member, membre());
    }

    #[test]
    fn parse_rejette_les_formes_invalides() {
        // Un seul segment : pas de membre.
        assert!(matches!(
            "tr-42".parse::<ComposedId>(),
            Err(ParseComposedIdError::TooFewSegments(_))
        ));
        // Segment vide (membre ou local).
        assert!(matches!(
            "navidrome1.".parse::<ComposedId>(),
            Err(ParseComposedIdError::InvalidSegment(_))
        ));
        assert!(matches!(
            ".tr-42".parse::<ComposedId>(),
            Err(ParseComposedIdError::InvalidSegment(_))
        ));
        assert!(matches!(
            "hub..navidrome1.tr-42".parse::<ComposedId>(),
            Err(ParseComposedIdError::InvalidSegment(_))
        ));
        // Espace dans un segment.
        assert!(matches!(
            "navi drome1.tr-42".parse::<ComposedId>(),
            Err(ParseComposedIdError::InvalidSegment(_))
        ));
    }

    #[test]
    fn try_new_rejette_un_segment_invalide() {
        // Un idLocal contenant le séparateur '.' casserait le round-trip :
        // il doit être rejeté à la construction.
        let err = ComposedId::try_new(vec![], membre(), LocalId("tr.42".into()))
            .expect_err("segment avec '.' invalide");
        assert!(matches!(err, ParseComposedIdError::InvalidSegment(_)));
    }

    #[test]
    fn validate_detecte_un_id_construit_sans_validation() {
        let id = ComposedId::new(membre(), LocalId("tr.42".into()));
        assert!(id.validate().is_err());
        let ok = ComposedId::new(membre(), local());
        assert!(ok.validate().is_ok());
    }
}
