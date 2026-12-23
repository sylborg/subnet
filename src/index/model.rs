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

/// Type d'entité indexée (ADR 0002 option 2 : `kind` contraint) : un index
/// d'occurrences, pas seulement des morceaux — la facade sert le browse
/// (`getArtists`/`getAlbumList*`/`getArtist`/`getAlbum`) depuis l'index seul
/// (issue #14 / D2, architecture §2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Artist,
    Album,
    Track,
}

impl EntryKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            EntryKind::Artist => "artist",
            EntryKind::Album => "album",
            EntryKind::Track => "track",
        }
    }
}

/// Une occurrence d'un contenu sur un membre du cluster.
///
/// - `kind` : `artist` / `album` / `track` (ADR 0002) ;
/// - `parent_local_id` : parent sur le **même membre** — artiste d'un album,
///   album d'un morceau (ADR 0002) ; `None` pour un artiste ;
/// - `entry_key` : clé de regroupement interne (issue #10 / C2, ADR 0002) :
///   `mbid:<uuid>` si MBID, sinon `heur:<titre>|<artiste>|<année>` normalisés.
///   Calculée à l'écriture par [`super::reconcile`], lue pour le
///   dédoublonnage ; **jamais exposée** dans les réponses API
///   (`#[serde(skip)]`).
/// - `score` : score du match heuristique dans [0, 1] (None si `exact_mbid`)
///   — tracé comme mode dégradé (invariant §5).
///
/// Pour un `album`, `title` = nom de l'album ; pour un `artist`, `title` =
/// `artist` = nom de l'artiste.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexEntry {
    pub kind: EntryKind,
    pub mbid: Option<MusicBrainzId>,
    pub member: MemberId,
    pub local_id: LocalId,
    /// ID local du parent sur le même membre (album d'un morceau, artiste
    /// d'un album) ; `None` pour un artiste.
    pub parent_local_id: Option<LocalId>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub year: Option<i64>,
    pub match_status: MatchStatus,
    #[serde(skip)]
    pub entry_key: String,
    pub score: Option<f64>,
    /// Métadonnées d'affichage et de tri (champs optionnels de la spec).
    pub media: MediaInfo,
}

/// Métadonnées optionnelles de la spec, reprises du membre telles quelles :
/// ordre des morceaux dans un album (`discNumber`, `track`), `duration`
/// (secondes, morceau ou album), `created` (date d'ajout d'un album,
/// ISO 8601, tri `newest` de `getAlbumList2`) et `cover_art`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaInfo {
    pub track: Option<i64>,
    pub disc: Option<i64>,
    pub duration: Option<i64>,
    pub created: Option<String>,
    /// `coverArt` annoncé par le membre. Opaque : il ne se déduit pas de l'id
    /// (chez Subsonic, `getCoverArt?id=5` désigne le média 5, pas l'artiste 5).
    pub cover_art: Option<String>,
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
