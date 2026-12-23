//! Brique 1 — Facade OpenSubsonic.
//!
//! Endpoints agrégés exposés aux clients (`search3`, `getAlbumList*`,
//! `stream`, `getCoverArt`…) ; les endpoints non fédérables seront servis
//! localement ou renvoyés à un membre par défaut.

pub(crate) mod admin;
pub mod from_index;
pub mod home;
pub mod numeric_ids;
pub mod proxy;
pub mod router;
pub mod shared;
pub mod subsonic;
pub mod xml;

pub use router::router;
