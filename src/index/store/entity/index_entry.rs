//! Entity de la table `index_entries` (index global, pivot MBID).
//!
//! Clé primaire composée `(member, local_id, kind)` : la provenance reste vérifiable
//! en base (invariant §1, colonnes séparées, jamais d'id « nu »).
//!
//! `scan_id` : génération du scan qui a écrit la ligne (issue #9, ADR 0002) —
//! permet la purge par génération (`scan_id <> courant`) **en fin de scan
//! complet uniquement**, dans la même transaction que le marquage `complete`
//! de `member_scans`. Un scan interrompu ou en échec ne purge donc jamais rien
//! (l'index est un cache, invariant §5). Interne : jamais exposé dans l'API.
//!
//! Réconciliation (issue #10 / C2, ADR 0002 option 2) :
//! - `entry_key` : clé de regroupement (`mbid:<uuid>` ou `heur:<…>`),
//!   indexée, **interne** (jamais exposée dans l'API) — permet le
//!   dédoublonnage inter-membres par `GROUP BY entry_key` à la lecture ;
//! - `score` : score du match heuristique dans [0, 1], NULL si `exact_mbid` ;
//! - `title_norm` / `artist_norm` : formes normalisées (minuscules, sans
//!   accents ni ponctuation), calculées côté Rust à l'écriture, avec un index
//!   composite `(title_norm, artist_norm, year)` pour le fallback heuristique.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "index_entries")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub member: String,
    #[sea_orm(primary_key, auto_increment = false)]
    pub local_id: String,
    /// `artist | album | track` (ADR 0002 option 2, issue #14 / D2). Dans la
    /// clé : un membre peut réutiliser un même id d'un type à l'autre.
    #[sea_orm(primary_key, auto_increment = false)]
    pub kind: String,
    /// Parent sur le même membre : artiste d'un album, album d'un morceau.
    pub parent_local_id: Option<String>,
    pub mbid: Option<String>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub year: Option<i64>,
    pub match_status: String,
    pub entry_key: String,
    pub score: Option<f64>,
    /// Métadonnées d'affichage et de tri (m0005) : voir `MediaInfo`.
    pub track: Option<i64>,
    pub disc: Option<i64>,
    pub duration: Option<i64>,
    pub created: Option<String>,
    /// `coverArt` du membre (m0012).
    pub cover_art: Option<String>,
    pub title_norm: String,
    pub artist_norm: String,
    pub scan_id: String,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
