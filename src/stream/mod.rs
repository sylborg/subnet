//! Brique 6 — Routeur de flux.
//!
//! **Relais via le Hub en v1** (issue #58 / SEC-N5) : le mode `direct`
//! (302 signée vers le membre) est refusé au chargement du manifeste tant
//! qu'aucun membre ne vérifie le jeton HMAC côté membre. Le jeton signé
//! (`token::StreamToken`, issue #18) est conservé pour la 302 du futur.

pub mod cover_cache;
pub mod relay;
pub mod router;
pub mod token;
