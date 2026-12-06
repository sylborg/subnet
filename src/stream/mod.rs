//! Brique 6 — Routeur de flux.
//!
//! Redirection 302 signée par défaut (membre joignable), relais via le Hub
//! en repli (membre derrière NAT), avec fallback si le membre est tombé.

pub mod relay;
pub mod router;
pub mod token;
