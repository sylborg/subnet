//! Politique de sélection de l'instance source (issue #11 / C3).
//!
//! Quand un même contenu (même MBID) est présent sur plusieurs membres du
//! cluster, le Hub choisit une **occurrence représentative** (celle exposée
//! dans les agrégats et servie en priorité par le flux) selon une
//! politique **configurable** (`source_policy` dans `config.toml`) :
//!
//! ```toml
//! # Ordre de préférence entre instances détenant un doublon.
//! # Critères reconnus, appliqués dans l'ordre :
//! #   "up"           — membre `up` avant `degraded` (fiabilité)
//! #   "member:<id>"  — épingler un membre précis en priorité
//! #   "direct"       — inopérant en v1 (tout membre est en relais, issue #58)
//! # Dernier recours si égalité : l'ordre du manifeste, puis l'id local.
//! source_policy = ["up"]
//! ```
//!
//! **Règles** :
//! - un membre `down` (indisponible) n'est **jamais** choisi : filtre dur,
//!   appliqué avant toute préférence (invariant §4) ;
//! - la politique est résolue **à la lecture**, jamais écrite dans l'index :
//!   réordonner = changer la config, **aucun ré-index** (critère C3).

use std::cmp::Ordering;
use std::collections::HashMap;

use crate::domain::MemberId;
use crate::error::{Error, Result};
use crate::index::model::IndexEntry;
use crate::registry::member::Transport;
use crate::registry::status::MemberStatus;

/// Critère de préférence d'une instance source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceCriterion {
    /// Transport direct (302 signée) préféré au relais — coût réseau.
    Direct,
    /// Membre `up` préféré à `degraded` — fiabilité.
    Up,
    /// Membre épinglé en priorité.
    Member(MemberId),
}

impl SourceCriterion {
    fn parse(s: &str) -> Result<Self> {
        match s {
            "direct" => Ok(Self::Direct),
            "up" => Ok(Self::Up),
            other => {
                if let Some(id) = other.strip_prefix("member:") {
                    let id = id.trim();
                    if id.is_empty() || id.contains('.') || id.contains(' ') {
                        return Err(Error::Config(format!(
                            "critère source_policy '{other}' : id de membre invalide (non vide, sans '.' ni espace)"
                        )));
                    }
                    return Ok(Self::Member(MemberId(id.to_string())));
                }
                Err(Error::Config(format!(
                    "critère source_policy inconnu : '{other}' (attendu : direct | up | member:<id>)"
                )))
            }
        }
    }
}

/// Politique de sélection ordonnée (lue dans la config, jamais en base).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourcePolicy {
    pub criteria: Vec<SourceCriterion>,
}

impl SourcePolicy {
    pub fn parse(raw: &[String]) -> Result<Self> {
        Ok(Self {
            criteria: raw
                .iter()
                .map(|s| SourceCriterion::parse(s.trim()))
                .collect::<Result<Vec<_>>>()?,
        })
    }
}

/// État d'un membre au moment de la sélection (transport + santé).
#[derive(Debug, Clone, Copy)]
pub struct MemberView {
    pub transport: Transport,
    pub status: MemberStatus,
}

/// Choisit l'occurrence représentative parmi les candidats (mêmes MBID).
///
/// 1. **Filtre dur** : membres `down` ou inconnus du registre exclus ;
/// 2. **Critères configurés**, appliqués dans l'ordre de `source_policy` ;
/// 3. **Ordre du manifeste**, puis `local_id` (déterministe).
///
/// Retourne `None` si aucun candidat n'est disponible.
pub fn select_source(
    candidates: &[IndexEntry],
    states: &HashMap<MemberId, MemberView>,
    policy: &SourcePolicy,
    manifest_order: &[MemberId],
) -> Option<IndexEntry> {
    let mut ok: Vec<&IndexEntry> = candidates
        .iter()
        .filter(|e| {
            states
                .get(&e.member)
                .is_some_and(|v| v.status.is_available())
        })
        .collect();
    if ok.is_empty() {
        return None;
    }
    let rank = |m: &MemberId| {
        manifest_order
            .iter()
            .position(|x| x == m)
            .unwrap_or(usize::MAX)
    };
    ok.sort_by(|a, b| {
        for c in &policy.criteria {
            let (va, vb) = (states[&a.member], states[&b.member]);
            let ord = match c {
                SourceCriterion::Direct => {
                    (vb.transport == Transport::Direct).cmp(&(va.transport == Transport::Direct))
                }
                SourceCriterion::Up => {
                    (vb.status == MemberStatus::Up).cmp(&(va.status == MemberStatus::Up))
                }
                SourceCriterion::Member(id) => (b.member == *id).cmp(&(a.member == *id)),
            };
            if ord != Ordering::Equal {
                return ord;
            }
        }
        // Dernier recours : ordre du manifeste, puis id local (déterministe).
        rank(&a.member)
            .cmp(&rank(&b.member))
            .then_with(|| a.local_id.0.cmp(&b.local_id.0))
    });
    ok.first().map(|e| (*e).clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{LocalId, MusicBrainzId};

    fn entry(member: &str, local: &str) -> IndexEntry {
        IndexEntry {
            kind: crate::index::model::EntryKind::Track,
            mbid: Some(MusicBrainzId("mbid-x".into())),
            member: MemberId(member.into()),
            local_id: LocalId(local.into()),
            parent_local_id: None,
            title: "T".into(),
            artist: "A".into(),
            album: "Al".into(),
            year: None,
            match_status: crate::index::model::MatchStatus::ExactMbid,
            entry_key: String::new(),
            score: None,
            media: Default::default(),
        }
    }

    fn states(entries: &[(&str, Transport, MemberStatus)]) -> HashMap<MemberId, MemberView> {
        entries
            .iter()
            .map(|(id, t, s)| {
                (
                    MemberId(id.to_string()),
                    MemberView {
                        transport: *t,
                        status: *s,
                    },
                )
            })
            .collect()
    }

    fn policy(raw: &[&str]) -> SourcePolicy {
        SourcePolicy::parse(&raw.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn parse_valide_et_invalide() {
        assert_eq!(
            policy(&["direct", "up", "member:nas"]),
            SourcePolicy {
                criteria: vec![
                    SourceCriterion::Direct,
                    SourceCriterion::Up,
                    SourceCriterion::Member(MemberId("nas".into()))
                ]
            }
        );
        assert!(SourcePolicy::parse(&["bogus".to_string()]).is_err());
        assert!(SourcePolicy::parse(&["member:".to_string()]).is_err());
        assert!(SourcePolicy::parse(&["member:a.b".to_string()]).is_err());
    }

    #[test]
    fn membre_down_jamais_choisi_filtre_dur() {
        let cands = vec![entry("m1", "a"), entry("m2", "b")];
        let st = states(&[
            ("m1", Transport::Direct, MemberStatus::Down),
            ("m2", Transport::Relay, MemberStatus::Up),
        ]);
        // Même épinglé, un membre down perd contre un membre disponible.
        let p = policy(&["member:m1"]);
        let sel = select_source(
            &cands,
            &st,
            &p,
            &[MemberId("m1".into()), MemberId("m2".into())],
        )
        .unwrap();
        assert_eq!(sel.member, MemberId("m2".into()));
        // Tous down -> aucune source.
        let st2 = states(&[
            ("m1", Transport::Direct, MemberStatus::Down),
            ("m2", Transport::Relay, MemberStatus::Down),
        ]);
        assert!(select_source(
            &cands,
            &st2,
            &p,
            &[MemberId("m1".into()), MemberId("m2".into())]
        )
        .is_none());
    }

    #[test]
    fn critere_direct_puis_up_puis_manifeste() {
        let cands = vec![
            entry("relay-up", "a"),
            entry("direct-degraded", "b"),
            entry("direct-up", "c"),
        ];
        let st = states(&[
            ("relay-up", Transport::Relay, MemberStatus::Up),
            ("direct-degraded", Transport::Direct, MemberStatus::Degraded),
            ("direct-up", Transport::Direct, MemberStatus::Up),
        ]);
        let order: Vec<MemberId> = vec![
            MemberId("relay-up".into()),
            MemberId("direct-degraded".into()),
            MemberId("direct-up".into()),
        ];

        // Politique ["direct", "up"] : direct-up gagne (direct d'abord, puis up).
        let sel = select_source(&cands, &st, &policy(&["direct", "up"]), &order).unwrap();
        assert_eq!(sel.member, MemberId("direct-up".into()));

        // Politique ["up"] seule : relay-up gagne (up bat degraded, transport ignoré).
        let sel = select_source(&cands, &st, &policy(&["up"]), &order).unwrap();
        assert_eq!(sel.member, MemberId("relay-up".into()));

        // Sans critère : ordre du manifeste -> relay-up (premier déclaré).
        let sel = select_source(&cands, &st, &SourcePolicy::default(), &order).unwrap();
        assert_eq!(sel.member, MemberId("relay-up".into()));
    }

    #[test]
    fn epinglage_member_et_reordonnancement_sans_toucher_aux_donnees() {
        // Critère C3 « réordonnancement sans ré-index complet » : la politique
        // n'est jamais écrite en base — changer de policy change la sélection
        // sur les MÊMES candidats, l'index est inchangé.
        let cands = vec![entry("m1", "a"), entry("m2", "b")];
        let st = states(&[
            ("m1", Transport::Relay, MemberStatus::Up),
            ("m2", Transport::Direct, MemberStatus::Up),
        ]);
        let order: Vec<MemberId> = vec![MemberId("m1".into()), MemberId("m2".into())];

        let avant = select_source(&cands, &st, &policy(&["direct"]), &order).unwrap();
        assert_eq!(avant.member, MemberId("m2".into()));

        // Réordonnancement par config seule : épingler m1.
        let apres = select_source(&cands, &st, &policy(&["member:m1"]), &order).unwrap();
        assert_eq!(apres.member, MemberId("m1".into()));

        // Les candidats (l'index) n'ont pas bougé.
        assert_eq!(cands.len(), 2);
    }
}
