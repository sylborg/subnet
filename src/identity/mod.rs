//! Brique 3 — Gestionnaire d'identités.
//!
//! Mapping utilisateur Hub → comptes par membre. Invariant : les permissions
//! sont réifiées par **compte de service** à chaque niveau ; jamais de
//! retransmission des credentials des utilisateurs finaux.

use std::collections::HashMap;

use crate::client::auth::md5_hex;
use crate::config::UserConfig;
use crate::domain::MemberId;
use crate::registry::manifest::{Credential, ResolvedMember};

/// Utilisateur du Hub (vu par la facade).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HubUser(pub String);

/// Credentials d'un utilisateur du Hub, côté facade.
#[derive(Debug, Clone)]
struct UserAuth {
    password: Option<String>,
    api_key: Option<String>,
}

/// Comparaison de chaînes en temps constant (évite la fuite par timing
/// sur la vérification des tokens — invariant §3).
fn ct_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut acc = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        acc |= x ^ y;
    }
    acc == 0
}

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
    /// Credentials des utilisateurs du Hub (auth côté facade).
    users: HashMap<HubUser, UserAuth>,
    /// user Hub → (membre → compte de service). `"*"` = mapping par défaut.
    mappings: HashMap<HubUser, HashMap<MemberId, ServiceAccount>>,
}

impl IdentityManager {
    /// Construit le gestionnaire depuis les utilisateurs de la config TOML et
    /// les membres du manifeste signé résolus (credentials issus de
    /// l'environnement, issue #5).
    pub fn from_resolved(users_cfg: &[UserConfig], resolved: &[ResolvedMember]) -> Self {
        let users = users_cfg
            .iter()
            .map(|u| {
                (
                    HubUser(u.name.clone()),
                    UserAuth {
                        password: u.password.clone(),
                        api_key: u.api_key.clone(),
                    },
                )
            })
            .collect();
        // v1 : un seul mapping par défaut, identique pour tous les users Hub :
        // le compte de service de chaque membre.
        let mut default: HashMap<MemberId, ServiceAccount> = HashMap::new();
        for r in resolved {
            let (api_key, password) = match &r.credential {
                Credential::ApiKey(k) => (Some(k.clone()), None),
                Credential::Password(p) => (None, Some(p.clone())),
            };
            let account = ServiceAccount {
                member: MemberId(r.def.id.clone()),
                user: r.def.service_user.clone(),
                api_key,
                password,
            };
            default.insert(account.member.clone(), account);
        }
        let mut mappings = HashMap::new();
        mappings.insert(HubUser("*".into()), default);
        Self { users, mappings }
    }

    /// Authentifie un client de la facade à partir des paramètres de la
    /// requête : `apiKey` (extension OpenSubsonic) prioritaire, sinon legacy
    /// `u`/`s`/`t` avec `t = md5hex(password + s)`, sinon legacy `p` =
    /// mot de passe hex-encodé (préfixe `enc:` accepté — ex. Ultrasonic
    /// envoie `p=enc:<hex>`). Retourne l'utilisateur Hub si les credentials
    /// sont valides, `None` sinon.
    ///
    /// Le `u` non authentifié ne sert jamais d'identité : sans vérification
    /// de `s`/`t`, `p` ou `apiKey`, aucun utilisateur n'est résolu.
    pub fn authenticate(&self, params: &HashMap<String, String>) -> Option<HubUser> {
        if let Some(key) = params.get("apiKey").filter(|k| !k.is_empty()) {
            return self
                .users
                .iter()
                .find(|(_, auth)| auth.api_key.as_deref().is_some_and(|k| ct_eq(k, key)))
                .map(|(user, _)| user.clone());
        }
        let user = params.get("u")?;
        let auth = self.users.get(&HubUser(user.clone()))?;
        // Legacy `p` : mot de passe hex-encodé, éventuellement préfixé "enc:"
        // (certains clients, ex. Ultrasonic, envoient p=enc:<hex>).
        if let Some(p) = params.get("p").filter(|v| !v.is_empty()) {
            let hex_str = p.strip_prefix("enc:").unwrap_or(p);
            let decoded = hex::decode(hex_str)
                .ok()
                .and_then(|b| String::from_utf8(b).ok());
            if let (Some(given), Some(password)) = (decoded, auth.password.as_deref()) {
                return ct_eq(&given, password).then(|| HubUser(user.clone()));
            }
            return None;
        }
        let salt = params.get("s")?;
        let token = params.get("t")?;
        let password = auth.password.as_deref()?;
        let expected = md5_hex(format!("{password}{salt}"));
        ct_eq(&expected, token).then(|| HubUser(user.clone()))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> IdentityManager {
        let users = vec![UserConfig {
            name: "sylborg".into(),
            password: Some("0ranacnaZ1995*".into()),
            api_key: Some("cle-api".into()),
        }];
        IdentityManager::from_resolved(&users, &[])
    }

    fn params(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn auth_token_legacy_s_t() {
        let m = manager();
        let mut p = params(&[("u", "sylborg"), ("s", "abc123")]);
        let t = md5_hex("0ranacnaZ1995*abc123");
        p.insert("t".into(), t);
        assert_eq!(m.authenticate(&p), Some(HubUser("sylborg".into())));
        // mauvais token -> None
        p.insert("t".into(), "00".into());
        assert_eq!(m.authenticate(&p), None);
    }

    #[test]
    fn auth_param_p_hex_avec_prefixe_enc() {
        // Ce qu'envoie Ultrasonic : p=enc:<hex du mot de passe>
        let m = manager();
        let hex_pwd = hex::encode("0ranacnaZ1995*");
        let p = params(&[("u", "sylborg"), ("p", &format!("enc:{hex_pwd}"))]);
        assert_eq!(m.authenticate(&p), Some(HubUser("sylborg".into())));
        // sans le préfixe enc: aussi accepté (spec legacy : p = hex)
        let p = params(&[("u", "sylborg"), ("p", &hex_pwd)]);
        assert_eq!(m.authenticate(&p), Some(HubUser("sylborg".into())));
        // mauvais mot de passe hex -> None
        let bad = hex::encode("mauvais");
        let p = params(&[("u", "sylborg"), ("p", &format!("enc:{bad}"))]);
        assert_eq!(m.authenticate(&p), None);
        // hex invalide -> None (pas de panic)
        let p = params(&[("u", "sylborg"), ("p", "enc:zz")]);
        assert_eq!(m.authenticate(&p), None);
    }

    #[test]
    fn auth_api_key_et_u_seul_refuse() {
        let m = manager();
        let p = params(&[("apiKey", "cle-api")]);
        assert_eq!(m.authenticate(&p), Some(HubUser("sylborg".into())));
        let p = params(&[("apiKey", "mauvaise")]);
        assert_eq!(m.authenticate(&p), None);
        // u sans s/t ni p ni apiKey -> jamais authentifié
        let p = params(&[("u", "sylborg")]);
        assert_eq!(m.authenticate(&p), None);
    }
}
