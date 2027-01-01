//! Comptes et accès gérés depuis `/admin` (ADR 0014), dans un fichier privé
//! voisin du manifeste. Le manifeste ne contient toujours que des noms de
//! variables : ce fichier donne leur valeur quand l'environnement ne l'a pas.

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{validate_users, UserConfig};
use crate::domain::MemberId;
use crate::error::{Error, Result};
use crate::identity::{resolve_home_accounts, IdentityManager};
use crate::registry::manifest::{CredentialRef, ResolvedMember};

/// Nom de variable → valeur.
pub type Secrets = BTreeMap<String, String>;

/// Compte créé dans `/admin`. Le protocole Subsonic (`md5(mot de passe +
/// sel)`) interdit de n'en garder qu'une empreinte.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedUser {
    pub name: String,
    pub password: String,
    #[serde(default)]
    pub admin: bool,
    #[serde(default)]
    pub home: Option<ManagedHome>,
}

/// Bibliothèque de rattachement ; son mot de passe est dans `secrets`.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedHome {
    pub member: String,
    pub user: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Managed {
    #[serde(default)]
    pub users: Vec<ManagedUser>,
    /// Rattachement choisi ici pour un compte de la configuration, à la place
    /// du sien ; `null` : aucun (lecture seule).
    #[serde(default)]
    pub homes: BTreeMap<String, Option<ManagedHome>>,
    #[serde(default)]
    pub secrets: Secrets,
}

/// Variable fictive d'un accès enregistré ici. L'hexadécimal évite que deux
/// noms voisins (`a-b`, `a_b`) partagent la même.
pub fn member_key(id: &MemberId) -> String {
    format!("SUBNET_WEB_MEMBER_{}", hex::encode(&id.0))
}

pub fn home_key(user: &str) -> String {
    format!("SUBNET_WEB_HOME_{}", hex::encode(user))
}

/// `user` rattaché à `home`, au lieu de son rattachement actuel.
fn with_home(user: UserConfig, home: Option<&ManagedHome>) -> UserConfig {
    UserConfig {
        home_member: home.map(|h| h.member.clone()),
        home_user: home.map(|h| h.user.clone()),
        home_credential: home.map(|_| CredentialRef::Password {
            env: home_key(&user.name),
        }),
        ..user
    }
}

impl ManagedUser {
    fn to_config(&self) -> UserConfig {
        let user = UserConfig {
            name: self.name.clone(),
            password: Some(self.password.clone()),
            api_key: None,
            home_member: None,
            home_user: None,
            home_credential: None,
            admin: self.admin,
        };
        with_home(user, self.home.as_ref())
    }
}

impl Managed {
    fn path(manifest: &Path) -> PathBuf {
        manifest.with_extension("comptes.json")
    }

    /// Fichier absent : rien n'a encore été géré depuis `/admin`.
    pub fn load(manifest: &Path) -> Result<Self> {
        let path = Self::path(manifest);
        let raw = match std::fs::read(&path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(Error::Config(format!("lecture de {}: {e}", path.display()))),
        };
        // Position seule : le détail de serde pourrait citer une valeur.
        serde_json::from_slice(&raw).map_err(|e| {
            Error::Config(format!(
                "{} illisible (ligne {}, colonne {})",
                path.display(),
                e.line(),
                e.column()
            ))
        })
    }

    /// Remplacement atomique ; lisible du seul utilisateur du service.
    pub fn save(&self, manifest: &Path) -> Result<()> {
        let path = Self::path(manifest);
        let json = serde_json::to_vec_pretty(self)
            .map_err(|_| Error::Config("comptes non sérialisables".into()))?;
        let tmp = path.with_extension("tmp");
        let _ = std::fs::remove_file(&tmp); // reste d'une écriture interrompue
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&tmp)?;
        file.write_all(&json)?;
        file.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Comptes de la configuration (rattachement d'ici s'il y en a un), puis
    /// ceux d'ici.
    pub fn all_users(&self, config: &[UserConfig]) -> Vec<UserConfig> {
        let ours = self.users.iter().map(ManagedUser::to_config);
        let declared = config
            .iter()
            .cloned()
            .map(|u| match self.homes.get(&u.name) {
                Some(home) => with_home(u, home.as_ref()),
                None => u,
            });
        declared.chain(ours).collect()
    }
}

/// Comptes en vigueur, remplacés d'un bloc quand l'administrateur les change.
pub struct Accounts {
    pub users: Vec<UserConfig>,
    pub identity: IdentityManager,
    /// Noms des comptes entièrement modifiables depuis `/admin`.
    pub managed: HashSet<String>,
}

impl Accounts {
    pub fn new(
        config: &[UserConfig],
        managed: &Managed,
        members: &[ResolvedMember],
    ) -> Result<Self> {
        let users = managed.all_users(config);
        validate_users(&users)?;
        let homes = resolve_home_accounts(&users, members, &managed.secrets)?;
        Ok(Self {
            identity: IdentityManager::from_resolved(&users, members, &homes),
            managed: managed.users.iter().map(|u| u.name.clone()).collect(),
            users,
        })
    }

    pub fn is_admin(&self, name: &str) -> bool {
        self.users.iter().any(|u| u.admin && u.name == name)
    }

    /// Mot de passe exact d'un compte, comparé en temps constant.
    pub fn check_password(&self, name: &str, password: &str) -> bool {
        let user = self.users.iter().find(|u| u.name == name);
        user.and_then(|u| u.password.as_deref())
            .is_some_and(|p| crate::registry::tokens_equal(p, password))
    }
}
