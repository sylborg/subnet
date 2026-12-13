//! Brique 4 — Index global pré-calculé.
//!
//! `musicBrainzId → (membre, id local)` ; fallback heuristique
//! (titre/artiste/année) avec score et statut « match faible » si MBID absent.

pub mod model;
pub mod scan;
pub mod store;

pub use model::{IndexEntry, MatchStatus, MemberScan, ScanStatus};
pub use store::IndexStore;
