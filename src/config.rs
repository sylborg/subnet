//! Chargement et validation de la configuration TOML.
//!
//! La config TOML porte les réglages et **secrets du Hub** (jamais commités :
//! `config.toml` est gitignoré). Les **membres du cluster** sont déclarés
//! séparément dans le manifeste JSON signé (`manifest_path`, voir
//! `src/registry/manifest.rs`, issue #5) : aucun credential de membre en clair
//! dans le dépôt, ils sont résolus depuis l'environnement au chargement.

use std::path::Path;

use serde::Deserialize;

use crate::client::models::AlbumListType;
use crate::error::{Error, Result};

#[derive(Debug, Clone, Deserialize)]
pub struct Config {
    /// Adresse d'écoute de la facade OpenSubsonic.
    pub listen_addr: String,
    /// URL SQLite de l'index global (créée si absente).
    pub database_url: String,
    /// Chemin du manifeste de cluster signé (JSON versionné, HMAC) déclarant
    /// les membres. Le fichier réel est gitignoré ; l'exemple commité est
    /// `manifest.example.json`.
    #[serde(default = "default_manifest_path")]
    pub manifest_path: String,
    /// Secret HMAC de signature/vérification du manifeste de cluster,
    /// préfixé `hex:` (≥ 16 octets). Génération : `openssl rand -hex 32`.
    pub manifest_hmac_secret: String,
    /// Secret HMAC des jetons de redirection **302 signée** (préfixé
    /// `hex:`). En v1 le mode `direct` est refusé au chargement (issue #58 /
    /// SEC-N5) et tout le flux est relayé : ce secret n'est pas encore utilisé
    /// par le routeur ; il le sera quand un membre saura vérifier le jeton
    /// HMAC côté membre (302 signée, issue #18).
    pub stream_token_secret: String,
    /// TTL des jetons de redirection signés (secondes) — idem, réservé à la
    /// 302 signée du futur (issue #18).
    pub stream_token_ttl_secs: u64,
    /// Intervalle des scans périodiques des membres (secondes).
    pub scan_interval_secs: u64,
    /// Intervalle du **sondage de santé** (`ping` + capacités) des membres
    /// (secondes, défaut 30) : la bascule `down` est appliquée à chaque sonde,
    /// les requêtes esquivent immédiatement les membres indisponibles (issue #7).
    #[serde(default = "default_health_check_interval_secs")]
    pub health_check_interval_secs: u64,
    /// Timeout d'une requête vers un membre (secondes). 120 s par défaut :
    /// un NAS derrière un reverse proxy ou en plein rescan de sa bibliothèque
    /// peut mettre plus de 60 s à répondre (504 du proxy à 60 s sinon).
    #[serde(default = "default_member_request_timeout_secs")]
    pub member_request_timeout_secs: u64,
    /// Utilisateurs du Hub autorisés à appeler la facade (clients finaux).
    #[serde(default)]
    pub users: Vec<UserConfig>,
    /// **Politique de sélection de l'instance source** (issue #11 / C3) :
    /// ordre de préférence entre instances détenant un doublon. Critères,
    /// appliqués dans l'ordre : `direct` (transport direct avant relais),
    /// `up` (membre `up` avant `degraded`), `member:<id>` (membre épinglé).
    /// Dernier recours : ordre du manifeste. Vide = ordre du manifeste seul.
    /// La politique est résolue à la lecture : la modifier ne ré-indexe rien.
    #[serde(default)]
    pub source_policy: Vec<String>,
    /// Listes d'albums **communes** aux utilisateurs du Hub (ADR 0008), les
    /// autres restant personnelles. Défaut : `highest` et `frequent` ; `[]` :
    /// tout personnel.
    #[serde(default = "default_shared_lists")]
    pub shared_lists: Vec<SharedList>,
    /// Adresse d'une médiathèque web : l'en-tête de `/admin` y renvoie.
    /// Absente : pas de lien.
    #[serde(default)]
    pub mediatheque_url: Option<String>,
    /// Fichier contenant la clé (phrase au choix) qui chiffre les comptes et
    /// accès gérés dans `/admin` (ADR 0014). Absent : cette gestion est fermée.
    #[serde(default)]
    pub accounts_key_file: Option<String>,
}

/// Liste d'albums qui peut être commune (ADR 0008).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SharedList {
    Highest,
    Frequent,
}

impl SharedList {
    /// La liste commune correspondant à un `type` de `getAlbumList*`.
    pub fn of(list_type: AlbumListType) -> Option<Self> {
        match list_type {
            AlbumListType::Highest => Some(Self::Highest),
            AlbumListType::Frequent => Some(Self::Frequent),
            _ => None,
        }
    }

    pub fn list_type(self) -> AlbumListType {
        match self {
            Self::Highest => AlbumListType::Highest,
            Self::Frequent => AlbumListType::Frequent,
        }
    }
}

pub fn default_shared_lists() -> Vec<SharedList> {
    vec![SharedList::Highest, SharedList::Frequent]
}

/// Utilisateur du Hub (client final), authentifié côté facade par token
/// legacy `u`/`s`/`t` (mot de passe) ou par `apiKey` (extension OpenSubsonic).
#[derive(Debug, Clone, Deserialize)]
pub struct UserConfig {
    pub name: String,
    /// Mot de passe : auth token legacy `t = md5hex(password + s)`. En clair,
    /// ou `{ file = "chemin" }` (credential systemd, ADR 0014).
    #[serde(default, deserialize_with = "secret")]
    pub password: Option<String>,
    /// apiKey OpenSubsonic (alternative au mot de passe), mêmes écritures.
    #[serde(default, deserialize_with = "secret")]
    pub api_key: Option<String>,
    /// **Bibliothèque de rattachement** (issue #76 / E5, modèle tranché par
    /// #75) : id d'un membre du manifeste — la bibliothèque « fait foi » de
    /// l'utilisateur pour les écritures et la lecture de son état. Optionnel
    /// : sans `home_member`, l'utilisateur est en lecture seule.
    #[serde(default)]
    pub home_member: Option<String>,
    /// Nom du compte de l'utilisateur **sur** sa bibliothèque de rattachement
    /// (défaut : `name`). Utilisé avec `home_credential`.
    #[serde(default)]
    pub home_user: Option<String>,
    /// Credential **délégué** de l'utilisateur sur sa bibliothèque de
    /// rattachement : apiKey ou mot de passe de *son* compte sur ce membre,
    /// résolu depuis l'environnement au chargement (jamais en clair, comme
    /// les comptes de service, issue #5). Requis si `home_member` est posé.
    #[serde(default)]
    pub home_credential: Option<crate::registry::manifest::CredentialRef>,
    /// Accès à l'interface d'administration `/admin` (ADR 0009). Exige un
    /// `password` ; ne donne aucun droit sur l'API Subsonic.
    #[serde(default)]
    pub admin: bool,
}

/// Longueur minimale de la clé des comptes : elle peut être attaquée hors ligne.
const MIN_KEY: usize = 20;

/// Secret seul dans son fichier, sans le saut de ligne final.
fn read_secret(path: &str) -> std::result::Result<String, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("lecture de {path}: {e}"))?;
    match text.trim_end_matches(['\r', '\n']) {
        "" => Err(format!("{path} est vide")),
        secret => Ok(secret.to_string()),
    }
}

/// `"valeur"` ou `{ file = "chemin" }`.
fn secret<'de, D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Secret {
        Plain(String),
        File { file: String },
    }
    match Secret::deserialize(d)? {
        Secret::Plain(value) => Ok(Some(value)),
        Secret::File { file } => read_secret(&file)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

fn default_manifest_path() -> String {
    "manifest.json".to_string()
}

fn default_member_request_timeout_secs() -> u64 {
    120
}

fn default_health_check_interval_secs() -> u64 {
    30
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| Error::Config(format!("lecture de {}: {e}", path.display())))?;
        let config: Config = toml::from_str(&raw)
            .map_err(|e| Error::Config(format!("parsing de {}: {e}", path.display())))?;
        config.validate()?;
        Ok(config)
    }

    /// Politique de sélection parsée et validée (issue #11 / C3).
    pub fn source_policy(&self) -> Result<crate::query::policy::SourcePolicy> {
        crate::query::policy::SourcePolicy::parse(&self.source_policy)
    }

    fn validate(&self) -> Result<()> {
        if self.listen_addr.trim().is_empty() {
            return Err(Error::Config("listen_addr vide".into()));
        }
        // Posée telle quelle dans un `href` : pas de `javascript:` ni consorts.
        if let Some(url) = &self.mediatheque_url {
            if !url.starts_with("https://") && !url.starts_with("http://") {
                return Err(Error::Config(
                    "mediatheque_url doit commencer par https:// ou http://".into(),
                ));
            }
        }
        if self.manifest_path.trim().is_empty() {
            return Err(Error::Config("manifest_path vide".into()));
        }
        if self.scan_interval_secs == 0 {
            return Err(Error::Config("scan_interval_secs doit être > 0".into()));
        }
        if self.health_check_interval_secs == 0 {
            return Err(Error::Config(
                "health_check_interval_secs doit être > 0".into(),
            ));
        }
        validate_users(&self.users)?;
        // Issue #11 (C3) : la politique de sélection est validée au chargement
        // (échec précoce sur un critère inconnu).
        self.source_policy()?;
        Ok(())
    }

    /// Secret HMAC du manifeste de cluster (décodé, ≥ 16 octets vérifié au chargement).
    pub fn manifest_secret_bytes(&self) -> Result<Vec<u8>> {
        let hex_str = self
            .manifest_hmac_secret
            .strip_prefix("hex:")
            .ok_or_else(|| {
                Error::Config("manifest_hmac_secret doit commencer par 'hex:'".into())
            })?;
        let bytes = hex::decode(hex_str)
            .map_err(|e| Error::Config(format!("secret HMAC du manifeste invalide: {e}")))?;
        crate::registry::manifest::normalize_secret(&bytes)?;
        Ok(bytes)
    }

    /// Clé des comptes gérés dans `/admin` : la phrase choisie par
    /// l'administrateur, lue dans `accounts_key_file`.
    pub fn accounts_key(&self) -> Result<Option<String>> {
        let Some(path) = &self.accounts_key_file else {
            return Ok(None);
        };
        let key =
            read_secret(path).map_err(|e| Error::Config(format!("accounts_key_file : {e}")))?;
        if key.chars().count() < MIN_KEY {
            return Err(Error::Config(format!(
                "accounts_key_file : clé trop courte, {MIN_KEY} caractères au moins"
            )));
        }
        Ok(Some(key))
    }

    /// Secret HMAC des jetons de flux.
    pub fn stream_secret_bytes(&self) -> Result<Vec<u8>> {
        let hex_str = self
            .stream_token_secret
            .strip_prefix("hex:")
            .ok_or_else(|| Error::Config("stream_token_secret doit commencer par 'hex:'".into()))?;
        hex::decode(hex_str).map_err(|e| Error::Config(format!("secret de jeton invalide: {e}")))
    }
}

/// Règles communes aux comptes de la configuration et de `/admin`.
pub fn validate_users(users: &[UserConfig]) -> Result<()> {
    if let Some(u) = users.iter().find(|u| u.admin && u.password.is_none()) {
        return Err(Error::Config(format!(
            "utilisateur '{}' : admin exige un password",
            u.name
        )));
    }
    if users.is_empty() {
        return Err(Error::Config(
            "aucun utilisateur déclaré (section [[users]] requise : la facade exige une auth)"
                .into(),
        ));
    }
    let mut user_names = std::collections::HashSet::new();
    // ADR 0005 §2 : unicité du compte délégué par bibliothèque — la paire
    // (home_member, home_user) identifie un compte sur un membre ; deux
    // utilisateurs Hub ne peuvent pas la partager (leurs écritures seraient
    // confondues sur le membre).
    let mut home_accounts = std::collections::HashSet::new();
    for u in users {
        // Le nom d'utilisateur entre dans le payload du jeton HMAC scopé
        // utilisateur (séparateur '.') : un '.' casserait le parsage (C5).
        if u.name.trim().is_empty() || u.name.contains('.') || u.name.contains(' ') {
            return Err(Error::Config(format!(
                "nom d'utilisateur '{}' invalide : non vide, sans '.' ni espace",
                u.name
            )));
        }
        if !user_names.insert(u.name.clone()) {
            return Err(Error::Config(format!(
                "utilisateur '{}' déclaré en double",
                u.name
            )));
        }
        let has_key = u.api_key.as_deref().is_some_and(|k| !k.is_empty());
        let has_pass = u.password.as_deref().is_some_and(|p| !p.is_empty());
        if !has_key && !has_pass {
            return Err(Error::Config(format!(
                "utilisateur '{}' : au moins un credential requis (password ou api_key)",
                u.name
            )));
        }
        // Issue #76 (E5) : bibliothèque de rattachement + credential délégué.
        if let Some(home) = &u.home_member {
            let id = crate::domain::MemberId(home.clone());
            if !id.is_valid_segment() {
                return Err(Error::Config(format!(
                        "utilisateur '{}' : home_member '{home}' invalide (segment non vide, sans '.' ni espace)",
                        u.name
                    )));
            }
            if u.home_credential.is_none() {
                return Err(Error::Config(format!(
                        "utilisateur '{}' : home_member '{home}' exige home_credential (référence env, jamais de secret en clair)",
                        u.name
                    )));
            }
            let home_user = u.home_user.as_deref().unwrap_or(u.name.as_str());
            if !home_accounts.insert((home.as_str(), home_user)) {
                return Err(Error::Config(format!(
                        "utilisateur '{}' : le compte '{home_user}' sur la bibliothèque '{home}' est déjà la bibliothèque de rattachement d'un autre utilisateur (unicité du compte délégué par membre, ADR 0005 §2)",
                        u.name
                    )));
            }
        } else if u.home_credential.is_some() {
            return Err(Error::Config(format!(
                "utilisateur '{}' : home_credential sans home_member",
                u.name
            )));
        }
        if let Some(hu) = &u.home_user {
            if hu.trim().is_empty() || hu.contains('.') || hu.contains(' ') {
                return Err(Error::Config(format!(
                    "utilisateur '{}' : home_user '{hu}' invalide (non vide, sans '.' ni espace)",
                    u.name
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_lists_refuse_une_liste_personnelle() {
        #[derive(Deserialize)]
        struct Lists {
            shared_lists: Vec<SharedList>,
        }
        let ok: Lists = toml::from_str(r#"shared_lists = ["frequent"]"#).expect("frequent");
        assert_eq!(ok.shared_lists, [SharedList::Frequent]);
        assert!(toml::from_str::<Lists>(r#"shared_lists = ["recent"]"#).is_err());
    }

    /// Écrit une config TOML temporaire (nom unique par test) et la charge.
    fn load_tmp(tag: &str, body: &str) -> Result<Config> {
        let path =
            std::env::temp_dir().join(format!("subnet-cfg-{tag}-{}.toml", std::process::id()));
        std::fs::write(&path, body).unwrap();
        let res = Config::load(&path);
        std::fs::remove_file(&path).ok();
        res
    }

    const HEADER: &str = r#"
listen_addr = "127.0.0.1:0"
database_url = "sqlite://test.db?mode=rwc"
manifest_path = "manifest.json"
manifest_hmac_secret = "hex:1111111111111111111111111111111111111111111111111111111111111111"
stream_token_secret = "hex:1111111111111111111111111111111111111111111111111111111111111111"
stream_token_ttl_secs = 300
scan_interval_secs = 3600
"#;

    /// ADR 0005 §2 : unicité du compte délégué par bibliothèque — deux
    /// utilisateurs Hub ne peuvent pas partager le même (home_member,
    /// home_user) : leurs écritures (favoris, playlists, scrobbles) seraient
    /// confondues sur le membre. Rejet au chargement, pas en silence.
    #[test]
    fn home_member_home_user_duplique_rejete() {
        let body = format!(
            r#"{HEADER}
[[users]]
name = "alice"
password = "x"
home_member = "nas"
home_user = "alice"
home_credential = {{ type = "api_key", env = "SUBNET_TEST_A_KEY" }}
[[users]]
name = "bob"
password = "y"
home_member = "nas"
home_user = "alice"
home_credential = {{ type = "api_key", env = "SUBNET_TEST_B_KEY" }}
"#
        );
        let err = load_tmp("dup", &body).expect_err("doublon (nas, alice) → rejet");
        let msg = err.to_string();
        assert!(
            msg.contains("alice") && msg.contains("nas") && msg.contains("bob"),
            "{msg}"
        );
    }

    /// Même home_member mais comptes distincts sur le membre (home_user
    /// différents, ou défaut = name distinct) → accepté : chaque
    /// utilisateur a son propre compte délégué sur la bibliothèque.
    #[test]
    fn home_member_partage_comptes_distincts_accepte() {
        let body = format!(
            r#"{HEADER}
[[users]]
name = "alice"
password = "x"
home_member = "nas"
home_credential = {{ type = "api_key", env = "SUBNET_TEST_A_KEY" }}
[[users]]
name = "bob"
password = "y"
home_member = "nas"
home_user = "bobby"
home_credential = {{ type = "api_key", env = "SUBNET_TEST_B_KEY" }}
"#
        );
        load_tmp("distincts", &body).expect("comptes distincts sur le même membre → accepté");
    }

    /// Configuration minimale lue depuis le disque ; `secret` : contenu du
    /// fichier cité par `password`.
    fn load_with_password_file(tag: &str, secret: Option<&str>) -> Result<Config> {
        let base = std::env::temp_dir().join(format!("subnet-{tag}-{}", std::process::id()));
        let (path, file) = (base.with_extension("toml"), base.with_extension("secret"));
        if let Some(secret) = secret {
            std::fs::write(&file, secret).unwrap();
        }
        let hex = "11".repeat(32);
        let text = format!(
            r#"
listen_addr = "127.0.0.1:0"
database_url = "sqlite::memory:"
manifest_hmac_secret = "hex:{hex}"
stream_token_secret = "hex:{hex}"
stream_token_ttl_secs = 300
scan_interval_secs = 3600
accounts_key_file = '{file}'
[[users]]
name = "alice"
password = {{ file = '{file}' }}
"#,
            file = file.display()
        );
        std::fs::write(&path, text).unwrap();
        let config = Config::load(&path);
        let _ = std::fs::remove_file(&path);
        config
    }

    #[test]
    fn mot_de_passe_lu_dans_un_fichier_sans_le_saut_de_ligne() {
        let config = load_with_password_file("mdp", Some(" avec espaces \n")).unwrap();
        assert_eq!(config.users[0].password.as_deref(), Some(" avec espaces "));
        let error = config.accounts_key().unwrap_err().to_string();
        assert!(error.contains("trop courte"), "{error}");
        assert!(!error.contains("avec espaces"), "{error}");
    }

    #[test]
    fn fichier_de_mot_de_passe_absent_ou_vide_refuse() {
        let missing = load_with_password_file("absent", None).unwrap_err();
        assert!(missing.to_string().contains("lecture de"), "{missing}");
        let empty = load_with_password_file("vide", Some("\n")).unwrap_err();
        assert!(empty.to_string().contains("est vide"), "{empty}");
    }
}
