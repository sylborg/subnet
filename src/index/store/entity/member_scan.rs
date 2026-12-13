//! Entity de la table `member_scans` : état du **dernier scan** d'un membre
//! (une ligne par membre, pas d'historique — issue #9, ADR 0002 option 2).
//!
//! - `status` : `running` (scan en cours ou interrompu — **repris** au prochain
//!   scan avec le même `scan_id`, depuis le checkpoint `offset`) ;
//!   `complete` (dernier scan terminé avec succès : purge par génération faite) ;
//!   `failed` (dernier scan en échec définitif : aucune purge, l'index reste
//!   un cache périmé mais cohérent, invariant §5).
//! - `offset` : checkpoint de pagination (`getAlbumList2` offset de la
//!   **prochaine** page à lire). Persisté après chaque page entièrement écrite,
//!   donc à la reprise tout ce qui est `< offset` a été écrit avec ce `scan_id`.
//!
//! Le statut est validé côté Rust à l'écriture et à la lecture (lecture stricte,
//! comme `match_status` — issue #55 / C8) : une valeur inconnue en base est une
//! erreur, jamais un statut par défaut.

use sea_orm::entity::prelude::*;

#[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
#[sea_orm(table_name = "member_scans")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub member: String,
    pub scan_id: String,
    pub status: String,
    pub offset: i64,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub entries: i64,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}

impl ActiveModelBehavior for ActiveModel {}
