//! Brique 4 — Index global pré-calculé.
//!
//! `musicBrainzId → (membre, id local)` ; fallback heuristique
//! (titre/artiste/année normalisés) avec score et statut « match faible »
//! si MBID absent (issue #10 / C2, module [`reconcile`]).

pub mod model;
pub mod reconcile;
pub mod scan;
pub mod stats;
pub mod store;

pub use model::{EntryKind, IndexEntry, MatchStatus, MemberScan, ScanStatus};
pub use reconcile::ContentGroup;
pub use stats::{format_index_stats, DuplicateGroup, IndexStats, MemberIndexStats};
pub use store::IndexStore;
