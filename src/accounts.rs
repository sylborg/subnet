//! Comptes et accès gérés depuis `/admin` (ADR 0014), dans un fichier chiffré
//! voisin du manifeste ; la clé vient d'ailleurs (`accounts_key_file`). Le manifeste ne contient toujours que des noms de
//! variables : ce fichier donne leur valeur quand l'environnement ne l'a pas.

use std::collections::{BTreeMap, HashSet};
use std::io::Write;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

use rand_core::{OsRng, RngCore};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305, NONCE_LEN};
use ring::pbkdf2;
use serde::{Deserialize, Serialize};

use crate::config::{validate_users, Config, UserConfig};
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

/// En-tête du fichier, authentifié avec son contenu.
const HEADER: &[u8] = b"subnet-comptes-v1\n";

const SALT_LEN: usize = 16;
/// Recommandation OWASP pour PBKDF2-HMAC-SHA256 : la clé est une phrase choisie.
const ROUNDS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();

fn cipher(key: &str, salt: &[u8]) -> Result<LessSafeKey> {
    let mut derived = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        ROUNDS,
        salt,
        key.as_bytes(),
        &mut derived,
    );
    let key = UnboundKey::new(&CHACHA20_POLY1305, &derived)
        .map_err(|_| Error::Config("clé des comptes inutilisable".into()))?;
    Ok(LessSafeKey::new(key))
}

/// En-tête, sel et nonce tirés au hasard à chaque écriture, texte chiffré.
fn encrypt(key: &str, mut data: Vec<u8>) -> Result<Vec<u8>> {
    let (mut salt, mut nonce) = ([0u8; SALT_LEN], [0u8; NONCE_LEN]);
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce);
    cipher(key, &salt)?
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(HEADER),
            &mut data,
        )
        .map_err(|_| Error::Config("chiffrement des comptes impossible".into()))?;
    Ok([HEADER, &salt, &nonce, &data].concat())
}

/// `None` : autre clé, fichier modifié ou non chiffré.
fn decrypt(key: &str, file: &[u8]) -> Option<Vec<u8>> {
    let (salt, rest) = file.strip_prefix(HEADER)?.split_at_checked(SALT_LEN)?;
    let (nonce, data) = rest.split_at_checked(NONCE_LEN)?;
    let nonce = Nonce::try_assume_unique_for_key(nonce).ok()?;
    let mut data = data.to_vec();
    let plain = cipher(key, salt)
        .ok()?
        .open_in_place(nonce, Aad::from(HEADER), &mut data)
        .ok()?;
    Some(plain.to_vec())
}

impl Managed {
    fn path(config: &Config) -> PathBuf {
        Path::new(&config.manifest_path).with_extension("comptes")
    }

    /// Fichier absent : rien n'a encore été géré depuis `/admin`.
    pub fn load(config: &Config) -> Result<Self> {
        let key = config.accounts_key()?;
        let path = Self::path(config);
        let file = match std::fs::read(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(Error::Config(format!("lecture de {}: {e}", path.display()))),
        };
        let key = key.ok_or_else(|| {
            Error::Config(format!(
                "{} est chiffré : accounts_key_file requis",
                path.display()
            ))
        })?;
        let json = decrypt(&key, &file).ok_or_else(|| {
            Error::Config(format!(
                "{} ne s'ouvre pas avec la clé de accounts_key_file (autre clé, ou fichier altéré)",
                path.display()
            ))
        })?;
        // Sans le détail de serde, qui pourrait citer une valeur.
        serde_json::from_slice(&json)
            .map_err(|_| Error::Config(format!("{} : contenu inattendu", path.display())))
    }

    /// Chiffre puis remplace le fichier de façon atomique. Sans clé, refus :
    /// jamais de mot de passe en clair sur le disque.
    pub fn save(&self, config: &Config) -> Result<()> {
        let key = config.accounts_key()?.ok_or_else(Self::closed)?;
        let path = Self::path(config);
        let json = serde_json::to_vec(self)
            .map_err(|_| Error::Config("comptes non sérialisables".into()))?;
        let tmp = path.with_extension("comptes.tmp");
        let _ = std::fs::remove_file(&tmp); // reste d'une écriture interrompue
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&tmp)?;
        file.write_all(&encrypt(&key, json)?)?;
        file.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    pub fn closed() -> Error {
        Error::BadRequest(
            "gestion des comptes et des accès fermée : accounts_key_file absent de la configuration"
                .into(),
        )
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

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "la phrase que j'ai choisie";

    #[test]
    fn le_fichier_ne_s_ouvre_qu_intact_et_avec_sa_cle() {
        let file = encrypt(KEY, b"mot-de-passe".to_vec()).unwrap();
        assert!(!file.windows(12).any(|w| w == b"mot-de-passe"));
        assert_eq!(decrypt(KEY, &file).unwrap(), b"mot-de-passe");
        assert!(decrypt("une autre phrase choisie", &file).is_none());
        let salt = HEADER.len();
        let nonce = salt + SALT_LEN;
        for i in [0, salt, nonce, nonce + NONCE_LEN, file.len() - 1] {
            let mut altered = file.clone();
            altered[i] ^= 1;
            assert!(decrypt(KEY, &altered).is_none(), "octet {i} modifié");
        }
        assert!(decrypt(KEY, b"{}").is_none(), "non chiffré");
    }

    #[test]
    fn deux_ecritures_identiques_different() {
        let write = || encrypt(KEY, b"x".to_vec()).unwrap();
        assert_ne!(write(), write());
    }
}
