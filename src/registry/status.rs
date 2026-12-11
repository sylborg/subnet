//! Statut de santé d'un membre (issue #7, B3) : trois états, consultables.
//!
//! - [`MemberStatus::Up`] : `ping` OK **et** extensions OpenSubsonic annoncées ;
//! - [`MemberStatus::Degraded`] : `ping` OK mais **aucune annonce** (noyau
//!   Subsonic 1.13+, issue #6) — membre joignable, le Hub se restreint au noyau
//!   pour lui (invariant §4) ;
//! - [`MemberStatus::Down`] : `ping` KO — membre indisponible, **esquivé** :
//!   aucune requête ne lui est adressée.
//!
//! Seuls `Up` et `Degraded` sont « disponibles » ([`MemberStatus::is_available`]) :
//! la bascule `Down` est immédiate (dès le `ping` KO du sondage périodique)
//! et les requêtes suivantes esquivent le membre sans erreur côté client.

use serde::{Deserialize, Serialize};

/// Statut de santé d'un membre du cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemberStatus {
    /// `ping` OK + extensions annoncées.
    Up,
    /// `ping` OK, aucune extension annoncée (noyau Subsonic 1.13+).
    Degraded,
    /// `ping` KO : indisponible, esquivé par toutes les requêtes.
    Down,
}

impl MemberStatus {
    /// Le membre peut-il recevoir des requêtes ? (`Up` ou `Degraded` oui,
    /// `Down` non — esquivé immédiatement).
    pub fn is_available(&self) -> bool {
        !matches!(self, MemberStatus::Down)
    }
}

impl std::fmt::Display for MemberStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            MemberStatus::Up => "up",
            MemberStatus::Degraded => "degraded",
            MemberStatus::Down => "down",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disponibilite_et_affichage() {
        assert!(MemberStatus::Up.is_available());
        assert!(MemberStatus::Degraded.is_available());
        assert!(!MemberStatus::Down.is_available());
        assert_eq!(MemberStatus::Up.to_string(), "up");
        assert_eq!(MemberStatus::Degraded.to_string(), "degraded");
        assert_eq!(MemberStatus::Down.to_string(), "down");
        // Round-trip serde (persisté dans le profil).
        let s = serde_json::to_string(&MemberStatus::Degraded).unwrap();
        assert_eq!(s, "\"degraded\"");
        assert_eq!(
            serde_json::from_str::<MemberStatus>(&s).unwrap(),
            MemberStatus::Degraded
        );
    }
}
