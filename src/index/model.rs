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
///
/// - `entry_key` : clé de regroupement interne (issue #10 / C2, ADR 0002) :
///   `mbid:<uuid>` si MBID, sinon `heur:<titre>|<artiste>|<année>` normalisés.
///   Calculée à l'écriture par [`super::reconcile`], lue pour le
///   dédoublonnage ; **jamais exposée** dans les réponses API
///   (`#[serde(skip)]`).
/// - `score` : score du match heuristique dans [0, 1] (None si `exact_mbid`)
///   — tracé comme mode dégradé (invariant §5).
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
    #[serde(skip)]
    pub entry_key: String,
    pub score: Option<f64>,
}

impl IndexEntry {
    pub fn composed_id(&self) -> ComposedId {
        ComposedId::new(self.member.clone(), self.local_id.clone())
    }
}

/// Statut d'un scan de membre (issue #9 / C1, ADR 0002) — persisté dans
/// `member_scans`, **une ligne par membre** (pas d'historique).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanStatus {
    /// Scan en cours, ou interrompu (processus arrêté) : **repris** au prochain
    /// scan avec le même `scan_id`, depuis le checkpoint `offset`.
    Running,
    /// Dernier scan terminé avec succès (purge par génération effectuée).
    Complete,
    /// Dernier scan en échec définitif : aucune purge, l'index reste un cache
    /// périmé mais cohérent (invariant §5).
    Failed,
}

/// État du dernier scan d'un membre (checkpoint de reprise, issue #9).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberScan {
    pub member: MemberId,
    /// Génération du scan (identifiant opaque, ex. 16 octets hex aléatoires).
    pub scan_id: String,
    pub status: ScanStatus,
    /// Checkpoint de pagination : offset de la **prochaine** page `getAlbumList2`
    /// à lire. Persisté après chaque page entièrement écrite avec ce `scan_id`.
    pub offset: i64,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    /// Nombre d'entrées écrites avec ce `scan_id`.
    pub entries: i64,
}
