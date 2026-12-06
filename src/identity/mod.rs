//! Brique 3 — Gestionnaire d'identités.
//!
//! Mapping utilisateur Hub → comptes par membre. Invariant : les permissions
//! sont réifiées par **compte de service** à chaque niveau ; jamais de
//! retransmission des credentials des utilisateurs finaux.

use std::collections::HashMap;

use crate::config::Config;
use crate::domain::MemberId;

/// Utilisateur du Hub (vu par la facade).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HubUser(pub String);

/// Compte de service d'un membre, utilisé par le Hub côté client.
#[derive(Debug, Clone)]
pub struct ServiceAccount {
    pub member: MemberId,
    pub user: String,
    /// apiKey OpenSubsonic si le membre la déclare, sinon mot de passe
    /// (auth token legacy `u`/`s`/`t` — seule auth d'un Subsonic pur).
    pub api_key: Option<String>,
    pub password: Option<String>,
}

pub struct IdentityManager {
    /// user Hub → (membre → compte de service). `"*"` = mapping par défaut.
    mappings: HashMap<HubUser, HashMap<MemberId, ServiceAccount>>,
}

impl IdentityManager {
    pub fn from_config(config: &Config) -> Self {
        // v1 : un seul mapping par défaut, identique pour tous les users Hub :
        // le compte de service de chaque membre.
        let mut default: HashMap<MemberId, ServiceAccount> = HashMap::new();
        for member in &config.members {
            let account = ServiceAccount {
                member: MemberId(member.id.clone()),
                user: member.service_user.clone(),
                api_key: member.api_key.clone(),
                password: member.password.clone(),
            };
            default.insert(account.member.clone(), account);
        }
        let mut mappings = HashMap::new();
        mappings.insert(HubUser("*".into()), default);
        Self { mappings }
    }

    /// Compte de service à utiliser pour `user` sur `member`.
    pub fn account_for(&self, user: &HubUser, member: &MemberId) -> Option<&ServiceAccount> {
        self.mappings
            .get(user)
            .and_then(|m| m.get(member))
            .or_else(|| {
                self.mappings
                    .get(&HubUser("*".into()))
                    .and_then(|m| m.get(member))
            })
    }
}
