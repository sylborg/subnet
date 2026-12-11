//! Profil de capacités d'un membre du cluster (issue #6, B2).
//!
//! À chaque découverte (`ping` + `getOpenSubsonicExtensions`, voir
//! [`super::health::HealthMonitor`]), le Hub **persiste** un profil par membre
//! dans la base SQLite (`member_profiles`) : santé, mode (extensions
//! annoncées ou noyau Subsonic 1.13+ seul), version serveur annoncée et
//! capacités brutes. Le profil est **affichable** via `subnet members`
//! ([`format_member_profiles`]).
//!
//! Comportement défini pour un membre **sans annonce** (`announced = false`,
//! ex. Subsonic pur 1.13+ qui ne connaît pas `getOpenSubsonicExtensions`) :
//! capacités vides, membre utilisable, et le Hub se restreint au noyau
//! 1.13+ pour ce membre — aucun appel hors noyau ne lui est adressé
//! (invariant §4, dégradation propre).

use serde::{Deserialize, Serialize};

use crate::client::models::OpenSubsonicExtension;
use crate::domain::MemberId;

use super::member::Member;
use super::status::MemberStatus;

/// Profil persisté de capacités d'un membre (snapshot à la découverte).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemberProfile {
    /// Membre concerné (clé primaire en base).
    pub member: MemberId,
    /// Endpoint du membre ( repris du manifeste).
    pub url: String,
    /// `ping` OK à la dernière découverte.
    pub healthy: bool,
    /// Le membre a répondu à `getOpenSubsonicExtensions` (`false` = aucune
    /// annonce → mode noyau Subsonic 1.13+, dégradation propre invariant §4).
    pub announced: bool,
    /// `serverVersion` annoncé par le membre au `ping` (si présent).
    pub server_version: Option<String>,
    /// Extensions OpenSubsonic annoncées (vide si `announced = false`).
    pub capabilities: Vec<OpenSubsonicExtension>,
    /// Horodatage de la dernière découverte (secondes Unix).
    pub updated_at: i64,
}

impl MemberProfile {
    /// Snapshot d'un membre après découverte (santé + capacités en mémoire).
    pub fn snapshot(member: &Member, announced: bool, updated_at: i64) -> Self {
        Self {
            member: member.id.clone(),
            url: member.url.clone(),
            healthy: member.status.is_available(),
            announced,
            server_version: member.server_version.clone(),
            capabilities: member.capabilities.clone(),
            updated_at,
        }
    }

    /// Statut déduit du profil persisté (issue #7) : `down` si `ping` KO,
    /// `up` si extensions annoncées, `degraded` sinon (noyau 1.13+).
    pub fn status(&self) -> MemberStatus {
        if !self.healthy {
            MemberStatus::Down
        } else if self.announced {
            MemberStatus::Up
        } else {
            MemberStatus::Degraded
        }
    }

    /// Le membre annonce-t-il l'extension OpenSubsonic `name` ?
    pub fn supports(&self, name: &str) -> bool {
        self.capabilities.iter().any(|e| e.name == name)
    }

    /// Horodatage formaté RFC 3339 (UTC) ; repli sur l'epoch si invalide.
    pub fn updated_at_rfc3339(&self) -> String {
        time::OffsetDateTime::from_unix_timestamp(self.updated_at)
            .ok()
            .and_then(|dt| {
                dt.format(&time::format_description::well_known::Rfc3339)
                    .ok()
            })
            .unwrap_or_else(|| format!("epoch={}", self.updated_at))
    }
}

/// Secondes Unix maintenant.
pub fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Rendu texte affichable des profils (commande `subnet members`).
pub fn format_member_profiles(profiles: &[MemberProfile]) -> String {
    let mut out = String::new();
    if profiles.is_empty() {
        out.push_str("aucun profil de membre persisté (découverte non encore faite)\n");
        return out;
    }
    for p in profiles {
        let health = match p.status() {
            MemberStatus::Up => "up (ping OK, extensions annoncées)",
            MemberStatus::Degraded => "degraded (ping OK, aucune annonce)",
            MemberStatus::Down => "down (ping KO — esquivé)",
        };
        let mode = if p.announced {
            "OpenSubsonic (extensions annoncées)"
        } else {
            "noyau Subsonic 1.13+ (aucune annonce — aucun appel hors noyau)"
        };
        let version = p
            .server_version
            .clone()
            .unwrap_or_else(|| "inconnue".to_string());
        let caps = if p.capabilities.is_empty() {
            "aucune".to_string()
        } else {
            p.capabilities
                .iter()
                .map(|e| {
                    let versions: Vec<String> = e.versions.iter().map(i64::to_string).collect();
                    if versions.is_empty() {
                        e.name.clone()
                    } else {
                        format!("{}[{}]", e.name, versions.join(", "))
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        out.push_str(&format!(
            "- {} — {}\n  statut: {health}\n  mode: {mode}\n  serveur: {version}\n  extensions: {caps}\n  profil mis à jour: {}\n",
            p.member,
            p.url,
            p.updated_at_rfc3339()
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(announced: bool) -> MemberProfile {
        MemberProfile {
            member: MemberId("nas".into()),
            url: "http://nas.local:4040".into(),
            healthy: true,
            announced,
            server_version: Some("0.7.3".into()),
            capabilities: if announced {
                vec![
                    OpenSubsonicExtension {
                        name: "lyrics".into(),
                        versions: vec![1, 2],
                    },
                    OpenSubsonicExtension {
                        name: "transcoding".into(),
                        versions: vec![1],
                    },
                ]
            } else {
                Vec::new()
            },
            updated_at: 1_765_000_000,
        }
    }

    #[test]
    fn supports_reflete_les_capacites_annoncees() {
        let p = profile(true);
        assert!(p.supports("lyrics"));
        assert!(p.supports("transcoding"));
        assert!(!p.supports("formPost"));
        let core = profile(false);
        assert!(!core.supports("lyrics"), "sans annonce → aucune capacité");
    }

    #[test]
    fn status_deduit_du_profil() {
        // (healthy, announced) → statut à 3 états (issue #7).
        let mut p = profile(true);
        assert_eq!(p.status(), MemberStatus::Up);
        p = profile(false);
        assert_eq!(p.status(), MemberStatus::Degraded);
        p.healthy = false;
        assert_eq!(p.status(), MemberStatus::Down);
    }

    #[test]
    fn format_affiche_statut_mode_et_extensions() {
        let mut down = profile(true);
        down.healthy = false;
        let txt = format_member_profiles(&[profile(true), profile(false), down]);
        assert!(txt.contains("nas"));
        assert!(txt.contains("statut: up (ping OK, extensions annoncées)"));
        assert!(txt.contains("statut: degraded (ping OK, aucune annonce)"));
        assert!(txt.contains("statut: down (ping KO — esquivé)"));
        assert!(txt.contains("OpenSubsonic (extensions annoncées)"));
        assert!(txt.contains("noyau Subsonic 1.13+"));
        assert!(txt.contains("lyrics[1, 2]"));
        assert!(txt.contains("transcoding[1]"));
        assert!(txt.contains("0.7.3"));
        assert!(
            txt.contains("2025-12-06"),
            "updated_at_rfc3339 formate la date: {txt}"
        );
        assert!(format_member_profiles(&[]).contains("aucun profil"));
    }

    #[test]
    fn round_trip_json_du_profil() {
        let p = profile(true);
        let json = serde_json::to_string(&p).expect("serialize");
        let back: MemberProfile = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(p, back);
    }
}
