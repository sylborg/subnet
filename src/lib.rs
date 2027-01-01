//! Subnet — surcouche de fédération pour serveurs Subsonic/OpenSubsonic.
//!
//! Le Hub agrège un cluster de serveurs membres (feuilles) et expose une
//! unique facade OpenSubsonic. Les six briques (cf. architecture.md §4) :
//!
//! 1. [`facade`] — facade OpenSubsonic (endpoints agrégés)
//! 2. [`registry`] — registre du cluster (manifeste signé, capacités, santé)
//! 3. [`identity`] — gestionnaire d'identités (user Hub → comptes de service)
//! 4. [`index`] — index global (`musicBrainzId → (membre, id local)`)
//! 5. [`query`] — moteur de requêtes (v1 : index seul)
//! 6. [`stream`] — routeur de flux (302 signée / relais)

pub mod accounts;
pub mod admin;
pub mod app;
pub mod client;
pub mod config;
pub mod domain;
pub mod error;
pub mod facade;
pub mod fetch;
pub mod identity;
pub mod index;
pub mod logging;
pub mod migration;
pub mod query;
pub mod registry;
pub mod stream;
