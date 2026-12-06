//! Modèle de l'index global.

use serde::{Deserialize, Serialize};

use crate::domain::{ComposedId, LocalId, MemberId, MusicBrainzId};

/// Statut de réconciliation d'une entrée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchStatus {
    /// Réconcilié par `musicBrainzId`.
    ExactMbid,
    /// Fallback heuristique (titre/artiste/année) — **mode dégradé** tracé
    /// comme tel (invariant §5) : c'est le chemin nominal pour un membre
    /// sans MBID (ex. Subsonic pur), pas un cas marginal.
    Heuristic,
    /// Match faible : à confirmer.
    WeakMatch,
}

impl MatchStatus {
    /// Entrée indexée en mode dégradé (pas de pivot MBID disponible).
    pub fn is_degraded(&self) -> bool {
        matches!(self, MatchStatus::Heuristic | MatchStatus::WeakMatch)
    }
}

/// Une occurrence d'un contenu sur un membre du cluster.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexEntry {
    pub mbid: Option<MusicBrainzId>,
    pub member: MemberId,
    pub local_id: LocalId,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub year: Option<i64>,
    pub match_status: MatchStatus,
}

impl IndexEntry {
    pub fn composed_id(&self) -> ComposedId {
        ComposedId::new(self.member.clone(), self.local_id.clone())
    }
}
