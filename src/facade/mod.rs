//! Brique 1 — Facade OpenSubsonic.
//!
//! Endpoints agrégés exposés aux clients (`search3`, `getAlbumList*`,
//! `stream`, `getCoverArt`…) ; les endpoints non fédérables seront servis
//! localement ou renvoyés à un membre par défaut.

pub mod proxy;
pub mod router;
pub mod subsonic;

pub use router::router;
