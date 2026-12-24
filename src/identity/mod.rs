//! Brique 3 — Gestionnaire d'identités.
//!
//! Mapping utilisateur Hub → comptes par membre. Invariant : les permissions
//! sont réifiées par **compte de service** à chaque niveau ; jamais de
//! retransmission des credentials des utilisateurs finaux.

use std::collections::HashMap;

use crate::client::auth::md5_hex;
use crate::config::UserConfig;
use crate::domain::MemberId;
use crate::error::{Error, Result};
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

/// Compte **délégué** d'un utilisateur sur sa bibliothèque de rattachement
/// (issue #76 / E5, modèle tranché par #75) : le credential de *son* compte
/// sur ce membre, utilisé uniquement pour les écritures et la lecture de son
/// état sur sa bibliothèque. Le catalogue du cluster reste lu avec le compte
/// de service.
#[derive(Debug, Clone)]
pub struct HomeAccount {
    pub user: HubUser,
    /// Membre = bibliothèque de rattachement (déclaré dans le manifeste).
    pub member: MemberId,
    /// Nom du compte de l'utilisateur **sur** ce membre.
    pub user_on_member: String,
    /// Credential délégué résolu depuis l'environnement (jamais en clair).
    pub credential: Credential,
}

/// Résout et valide les bibliothèques de rattachement des utilisateurs
/// (issue #76 / E5) : le membre de rattachement doit être **déclaré dans le
/// manifeste vérifié** (rejet au chargement sinon, pas ignoré en silence), et
/// le credential délégué est résolu depuis l'environnement — jamais en clair,
/// jamais loggué (comme les comptes de service, issue #5).
pub fn resolve_home_accounts(
    users_cfg: &[UserConfig],
    resolved: &[ResolvedMember],
) -> Result<Vec<HomeAccount>> {
    let known: std::collections::HashSet<&str> =
        resolved.iter().map(|r| r.def.id.as_str()).collect();
    let mut out = Vec::new();
    for u in users_cfg {
        let Some(home) = &u.home_member else {
            continue;
        };
        if !known.contains(home.as_str()) {
            return Err(Error::Config(format!(
                "utilisateur '{}' : home_member '{home}' absent du manifeste vérifié (rejet au chargement)",
                u.name
            )));
        }
        // home_credential est requis si home_member est posé (validé par Config).
        let cred_ref = u.home_credential.as_ref().ok_or_else(|| {
            Error::Config(format!("utilisateur '{}' : home_credential requis", u.name))
        })?;
        let credential = cred_ref.resolve(home)?;
        out.push(HomeAccount {
            user: HubUser(u.name.clone()),
            member: MemberId(home.clone()),
            user_on_member: u.home_user.clone().unwrap_or_else(|| u.name.clone()),
            credential,
        });
    }
    Ok(out)
}

pub struct IdentityManager {
    /// Credentials des utilisateurs du Hub (auth côté facade).
    users: HashMap<HubUser, UserAuth>,
    /// user Hub → (membre → compte). `"*"` = mapping par défaut (compte de
    /// service de chaque membre) ; un user avec bibliothèque de rattachement
    /// a en plus son compte délégué sur ce membre (issue #76 / E5).
    mappings: HashMap<HubUser, HashMap<MemberId, ServiceAccount>>,
    /// Bibliothèque de rattachement de chaque utilisateur qui en a une.
    homes: HashMap<HubUser, HomeAccount>,
}

impl IdentityManager {
    /// Construit le gestionnaire depuis les utilisateurs de la config TOML,
    /// les membres du manifeste signé résolus (credentials issus de
    /// l'environnement, issue #5) et les comptes délégués résolus
    /// (bibliothèques de rattachement, issue #76).
    pub fn from_resolved(
        users_cfg: &[UserConfig],
        resolved: &[ResolvedMember],
        homes: &[HomeAccount],
    ) -> Self {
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
        // Mapping par défaut, identique pour tous les users Hub : le compte de
        // service de chaque membre.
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
        // Compte délégué de chaque utilisateur sur sa bibliothèque de
        // rattachement (issue #76) : prioritaire pour ce membre via
        // `account_for` (mapping user avant mapping "*").
        for h in homes {
            let (api_key, password) = match &h.credential {
                Credential::ApiKey(k) => (Some(k.clone()), None),
                Credential::Password(p) => (None, Some(p.clone())),
            };
            let account = ServiceAccount {
                member: h.member.clone(),
                user: h.user_on_member.clone(),
                api_key,
                password,
            };
            mappings
                .entry(h.user.clone())
                .or_default()
                .insert(h.member.clone(), account);
        }
        // **Métrique identity** (issue #22 / F1) : résolution des comptes de
        // service / délégués (comptés, jamais les credentials).
        tracing::info!(metric = "identity.resolve", users = %users_cfg.len(), homes = %homes.len(), members = %resolved.len(), "identités résolues");
        let homes = homes.iter().map(|h| (h.user.clone(), h.clone())).collect();
        Self {
            users,
            mappings,
            homes,
        }
    }

    /// Authentifie un client de la facade à partir des paramètres de la
    /// requête : `apiKey` (extension OpenSubsonic) prioritaire, sinon legacy
    /// `u`/`s`/`t` avec `t = md5hex(password + s)`, sinon legacy `p` =
    /// mot de passe en clair ou hex-encodé (`enc:<hex>`, ex. Ultrasonic).
    /// Retourne l'utilisateur Hub si les credentials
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
        // Legacy `p` : en clair, ou hex-encodé avec le préfixe "enc:" (ex.
        // Ultrasonic). L'hexadécimal sans préfixe reste toléré.
        if let Some(p) = params.get("p").filter(|v| !v.is_empty()) {
            let password = auth.password.as_deref()?;
            let hex_str = p.strip_prefix("enc:");
            let decoded = hex::decode(hex_str.unwrap_or(p))
                .ok()
                .and_then(|b| String::from_utf8(b).ok());
            let valid = decoded.is_some_and(|given| ct_eq(&given, password))
                || (hex_str.is_none() && ct_eq(p, password));
            return valid.then(|| HubUser(user.clone()));
        }
        let salt = params.get("s")?;
        let token = params.get("t")?;
        let password = auth.password.as_deref()?;
        let expected = md5_hex(format!("{password}{salt}"));
        ct_eq(&expected, token).then(|| HubUser(user.clone()))
    }

    /// Bibliothèque de rattachement de `user` et son compte délégué ; `None` :
    /// utilisateur en lecture seule (ADR 0005 §7).
    pub fn home_of(&self, user: &HubUser) -> Option<&HomeAccount> {
        self.homes.get(user)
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

    /// Identifiants **factices** de l'utilisateur de test (jamais une valeur
    /// réelle : le dépôt est public, issue #84).
    const TEST_USER: &str = "utilisateur-test";
    const TEST_PASSWORD: &str = "mot-de-passe-factice";

    fn manager() -> IdentityManager {
        let users = vec![UserConfig {
            name: TEST_USER.into(),
            password: Some(TEST_PASSWORD.into()),
            api_key: Some("cle-api".into()),
            home_member: None,
            home_user: None,
            home_credential: None,
            admin: false,
        }];
        IdentityManager::from_resolved(&users, &[], &[])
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
        let mut p = params(&[("u", TEST_USER), ("s", "abc123")]);
        let t = md5_hex(format!("{TEST_PASSWORD}abc123"));
        p.insert("t".into(), t);
        assert_eq!(m.authenticate(&p), Some(HubUser(TEST_USER.into())));
        // mauvais token -> None
        p.insert("t".into(), "00".into());
        assert_eq!(m.authenticate(&p), None);
    }

    #[test]
    fn auth_param_p_hex_avec_prefixe_enc() {
        // Ce qu'envoie Ultrasonic : p=enc:<hex du mot de passe>
        let m = manager();
        let hex_pwd = hex::encode(TEST_PASSWORD);
        let p = params(&[("u", TEST_USER), ("p", &format!("enc:{hex_pwd}"))]);
        assert_eq!(m.authenticate(&p), Some(HubUser(TEST_USER.into())));
        // hex sans le préfixe enc: : toléré
        let p = params(&[("u", TEST_USER), ("p", &hex_pwd)]);
        assert_eq!(m.authenticate(&p), Some(HubUser(TEST_USER.into())));
        // mauvais mot de passe hex -> None
        let bad = hex::encode("mauvais");
        let p = params(&[("u", TEST_USER), ("p", &format!("enc:{bad}"))]);
        assert_eq!(m.authenticate(&p), None);
        // hex invalide -> None (pas de panic)
        let p = params(&[("u", TEST_USER), ("p", "enc:zz")]);
        assert_eq!(m.authenticate(&p), None);
    }

    #[test]
    fn auth_param_p_en_clair() {
        let m = manager();
        let p = params(&[("u", TEST_USER), ("p", TEST_PASSWORD)]);
        assert_eq!(m.authenticate(&p), Some(HubUser(TEST_USER.into())));
        let p = params(&[("u", TEST_USER), ("p", "mauvais")]);
        assert_eq!(m.authenticate(&p), None);
        // `enc:` annonce de l'hexadécimal, jamais du clair
        let p = params(&[("u", TEST_USER), ("p", &format!("enc:{TEST_PASSWORD}"))]);
        assert_eq!(m.authenticate(&p), None);
    }

    #[test]
    fn auth_api_key_et_u_seul_refuse() {
        let m = manager();
        let p = params(&[("apiKey", "cle-api")]);
        assert_eq!(m.authenticate(&p), Some(HubUser(TEST_USER.into())));
        let p = params(&[("apiKey", "mauvaise")]);
        assert_eq!(m.authenticate(&p), None);
        // u sans s/t ni p ni apiKey -> jamais authentifié
        let p = params(&[("u", TEST_USER)]);
        assert_eq!(m.authenticate(&p), None);
    }

    fn resolved_member(id: &str, service_user: &str, key: &str) -> ResolvedMember {
        ResolvedMember {
            def: crate::registry::manifest::ManifestMember {
                id: id.to_string(),
                url: format!("https://{id}.example.tld"),
                transport: crate::registry::member::Transport::Relay,
                service_user: service_user.to_string(),
                contact: None,
                credential: crate::registry::manifest::CredentialRef::ApiKey {
                    env: format!("SUBNET_TEST_{id}_KEY"),
                },
                notify: None,
            },
            credential: Credential::ApiKey(key.to_string()),
            notify_token: None,
        }
    }

    /// Issue #76 (E5) : `account_for(user, home)` renvoie le compte
    /// **délégué** de l'utilisateur sur sa bibliothèque de rattachement ;
    /// les autres membres restent servis par le compte de service.
    #[test]
    fn account_for_home_delegue_puis_compte_de_service() {
        let users = vec![UserConfig {
            name: "alice".into(),
            password: Some("pw".into()),
            api_key: None,
            home_member: Some("nas".into()),
            home_user: None,
            home_credential: Some(crate::registry::manifest::CredentialRef::ApiKey {
                env: "SUBNET_TEST_ALICE_NAS_KEY".into(),
            }),
            admin: false,
        }];
        let resolved = vec![
            resolved_member("nas", "subnet", "SVC-NAS"),
            resolved_member("m2", "subnet", "SVC-M2"),
        ];
        let homes = vec![HomeAccount {
            user: HubUser("alice".into()),
            member: MemberId("nas".into()),
            user_on_member: "alice".into(),
            credential: Credential::ApiKey("DELEGUE-ALICE".into()),
        }];
        let m = IdentityManager::from_resolved(&users, &resolved, &homes);

        let home = m
            .account_for(&HubUser("alice".into()), &MemberId("nas".into()))
            .expect("compte délégué sur la bibliothèque de rattachement");
        assert_eq!(home.api_key.as_deref(), Some("DELEGUE-ALICE"));
        assert_eq!(home.user, "alice", "home_user défaut = name");
        assert_eq!(home.member, MemberId("nas".into()));

        // Autre membre → compte de service (mapping "*").
        let other = m
            .account_for(&HubUser("alice".into()), &MemberId("m2".into()))
            .expect("compte de service sur m2");
        assert_eq!(other.user, "subnet");
        assert_eq!(other.api_key.as_deref(), Some("SVC-M2"));
    }

    /// Issue #76 : rejet au chargement si le membre de rattachement est
    /// absent du manifeste vérifié (pas ignoré en silence).
    #[test]
    fn resolve_home_accounts_rejette_home_absent_du_manifeste() {
        let users = vec![UserConfig {
            name: "alice".into(),
            password: Some("pw".into()),
            api_key: None,
            home_member: Some("ghost".into()),
            home_user: None,
            home_credential: Some(crate::registry::manifest::CredentialRef::ApiKey {
                env: "SUBNET_TEST_GHOST_KEY".into(),
            }),
            admin: false,
        }];
        let resolved = vec![resolved_member("nas", "subnet", "SVC-NAS")];
        let err = resolve_home_accounts(&users, &resolved).expect_err("home absent → rejet");
        let msg = err.to_string();
        assert!(msg.contains("ghost") && msg.contains("manifeste"), "{msg}");
    }

    /// Issue #76 : home_member posé sans home_credential → rejet (validation
    /// de la config, avant même la résolution env).
    #[test]
    fn home_member_sans_home_credential_rejete() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("subnet-home-test-{}.toml", std::process::id()));
        std::fs::write(
            &path,
            r#"
listen_addr = "127.0.0.1:0"
database_url = "sqlite://test.db?mode=rwc"
manifest_path = "manifest.json"
manifest_hmac_secret = "hex:1111111111111111111111111111111111111111111111111111111111111111"
stream_token_secret = "hex:1111111111111111111111111111111111111111111111111111111111111111"
stream_token_ttl_secs = 300
scan_interval_secs = 3600
[[users]]
name = "alice"
password = "x"
home_member = "nas"
"#,
        )
        .unwrap();
        let err = crate::config::Config::load(&path).expect_err("home_credential requis");
        assert!(err.to_string().contains("home_credential"), "{err}");
        std::fs::remove_file(&path).ok();
    }
}
