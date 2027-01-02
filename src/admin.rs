//! Administration : désactiver, réactiver, supprimer une bibliothèque (ADR
//! 0009, logique commune à l'interface web et au CLI) ; ajouter une
//! bibliothèque et gérer les comptes (ADR 0014, interface web seule).

use std::path::Path;
use std::time::Duration;

use crate::accounts::{home_key, member_key, Accounts, Managed, ManagedHome, ManagedUser};
use crate::app::AppState;
use crate::client::{ClientError, OpenSubsonicClient};
use crate::config::{Config, UserConfig};
use crate::domain::MemberId;
use crate::error::{Error, Result};
use crate::index::store::IndexStore;
use crate::registry::manifest::{
    Credential, CredentialRef, ManifestBody, ManifestMember, SignedManifest,
};
use crate::registry::member::{Member, Transport};
use crate::registry::status::MemberStatus;

/// Délai d'un essai de connexion à une bibliothèque.
const TRY_TIMEOUT: Duration = Duration::from_secs(15);
pub const MIN_PASSWORD: usize = 10;

/// Bibliothèque saisie dans `/admin`.
pub struct Library {
    pub id: MemberId,
    pub url: String,
    pub service_user: String,
    pub credential: Credential,
}

fn bad(text: impl Into<String>) -> Error {
    Error::BadRequest(text.into())
}

/// Noms saisis dans `/admin` : plus stricts que ceux des fichiers (`*`, par
/// exemple, désigne tous les utilisateurs dans la brique identités).
fn check_name(name: &str) -> Result<()> {
    let ok = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    if name.is_empty() || name.chars().count() > 40 || !name.chars().all(ok) {
        return Err(bad(format!(
            "« {name} » : lettres, chiffres, « - » et « _ » seulement, 40 au plus"
        )));
    }
    Ok(())
}

fn check_new_password(password: &str) -> Result<()> {
    let length = password.chars().count();
    if !(MIN_PASSWORD..=200).contains(&length) || password.chars().any(char::is_control) {
        return Err(bad(format!(
            "mot de passe : {MIN_PASSWORD} caractères au moins"
        )));
    }
    Ok(())
}

/// Le compte ouvre-t-il cette bibliothèque ? Rien n'est enregistré sans cela.
async fn try_login(client: OpenSubsonicClient, what: &str) -> Result<()> {
    match client.ping().await {
        Ok(_) => Ok(()),
        Err(ClientError::Subsonic { message, .. }) => {
            Err(bad(format!("{what} refuse ce compte : {message}")))
        }
        Err(e) => {
            tracing::warn!(error = %e, "essai de connexion à une bibliothèque en échec");
            Err(bad(format!(
                "{what} ne répond pas comme un serveur Subsonic à cette adresse"
            )))
        }
    }
}

/// Garde-fous avant de désactiver ou supprimer `id` ; `active` : les membres
/// actuellement actifs.
fn guard(users: &[UserConfig], active: &[MemberId], id: &MemberId) -> Result<()> {
    if let Some(u) = users
        .iter()
        .find(|u| u.home_member.as_deref() == Some(id.0.as_str()))
    {
        return Err(Error::BadRequest(format!(
            "'{id}' est la bibliothèque de rattachement de l'utilisateur '{}'",
            u.name
        )));
    }
    if !active.iter().any(|m| m != id) {
        return Err(Error::BadRequest(format!(
            "'{id}' est la dernière bibliothèque active"
        )));
    }
    Ok(())
}

/// Retire `id` du manifeste signé (réécrit) puis purge son index. Retourne le
/// nombre de membres restants et d'entrées purgées.
pub async fn remove_from_cluster(
    config: &Config,
    store: &IndexStore,
    id: &MemberId,
) -> Result<(usize, u64)> {
    let secret = config.manifest_secret_bytes()?;
    let path = Path::new(&config.manifest_path);
    let mut body = SignedManifest::load(path, &secret)?.manifest;
    let disabled = store.disabled_members().await?;
    let active: Vec<MemberId> = body
        .members
        .iter()
        .map(|m| MemberId(m.id.clone()))
        .filter(|m| !disabled.contains(m))
        .collect();
    let before = body.members.len();
    body.members.retain(|m| m.id != id.0);
    if body.members.len() == before {
        return Err(Error::UnknownMember(id.0.clone()));
    }
    let mut managed = Managed::load(config)?;
    guard(&managed.all_users(&config.users), &active, id)?;
    body.validate()?;
    SignedManifest::save(&body, path, &secret)?;
    if managed.secrets.remove(&member_key(id)).is_some() {
        managed.save(config)?;
    }
    let purged = store.delete_member(id).await?;
    Ok((body.members.len(), purged))
}

impl AppState {
    /// Désactive (index conservé mais masqué) ou réactive une bibliothèque,
    /// à chaud.
    pub async fn set_member_enabled(&self, id: &MemberId, enabled: bool) -> Result<()> {
        let _lock = self.admin_lock.lock().await;
        let members = self.registry.members().await;
        if !members.iter().any(|m| &m.id == id) {
            return Err(Error::UnknownMember(id.0.clone()));
        }
        if !enabled {
            let active: Vec<MemberId> = members
                .into_iter()
                .filter(|m| !m.disabled)
                .map(|m| m.id)
                .collect();
            guard(&self.accounts().users, &active, id)?;
        }
        self.store.set_disabled(id, !enabled).await?;
        self.registry.set_disabled(id, !enabled).await;
        Ok(())
    }

    /// Supprime une bibliothèque du cluster, à chaud.
    pub async fn remove_member(&self, id: &MemberId) -> Result<()> {
        let _lock = self.admin_lock.lock().await;
        remove_from_cluster(&self.config, &self.store, id).await?;
        self.registry.remove(id).await;
        Ok(())
    }

    /// Enregistre comptes, accès et (s'il est donné) manifeste, après avoir
    /// vérifié que le Hub redémarrerait avec, puis applique les comptes.
    fn commit(&self, managed: &Managed, body: Option<ManifestBody>) -> Result<()> {
        let path = Path::new(&self.config.manifest_path);
        let secret = self.config.manifest_secret_bytes()?;
        let mut signed = SignedManifest::load(path, &secret)?;
        if let Some(body) = &body {
            body.validate()?;
            signed = SignedManifest::sign(body, &secret)?;
        }
        let members = signed.resolve_members_with(&managed.secrets)?;
        let accounts = Accounts::new(&self.config.users, managed, &members)?;
        let before = Managed::load(&self.config)?;
        managed.save(&self.config)?;
        if let Some(body) = &body {
            if let Err(e) = SignedManifest::save(body, path, &secret) {
                before.save(&self.config)?;
                return Err(e);
            }
        }
        self.set_accounts(accounts);
        Ok(())
    }

    /// Comptes et accès à modifier ; refus sans clé pour les chiffrer.
    fn managed(&self) -> Result<Managed> {
        if self.config.accounts_key_file.is_none() {
            return Err(Managed::closed());
        }
        Managed::load(&self.config)
    }

    /// Ajoute une bibliothèque, ou change l'accès de `library.id`
    /// (`existing`), à chaud. Son compte de service est essayé d'abord.
    pub async fn save_library(&self, library: Library, existing: bool) -> Result<()> {
        let _lock = self.admin_lock.lock().await;
        let mut managed = self.managed()?;
        let id = library.id;
        let path = Path::new(&self.config.manifest_path);
        let secret = self.config.manifest_secret_bytes()?;
        let mut body = SignedManifest::load(path, &secret)?.manifest;
        let url = library.url.trim().trim_end_matches('/').to_string();
        let same_url = |m: &&ManifestMember| m.url.trim_end_matches('/') == url && m.id != id.0;
        if let Some(other) = body.members.iter().find(same_url) {
            return Err(bad(format!(
                "cette adresse est déjà celle de '{}'",
                other.id
            )));
        }
        let env = member_key(&id);
        let credential = match &library.credential {
            Credential::ApiKey(_) => CredentialRef::ApiKey { env: env.clone() },
            Credential::Password(_) => CredentialRef::Password { env: env.clone() },
        };
        let position = body.members.iter().position(|m| m.id == id.0);
        let def = match (position, existing) {
            (Some(i), true) => {
                let member = &mut body.members[i];
                member.url = url;
                member.service_user = library.service_user;
                member.credential = credential;
                member.clone()
            }
            (None, false) => {
                check_name(&id.0)?;
                let member = ManifestMember {
                    id: id.0.clone(),
                    url,
                    transport: Transport::Relay,
                    service_user: library.service_user,
                    contact: None,
                    credential,
                    notify: None,
                };
                body.members.push(member.clone());
                member
            }
            (Some(_), false) => return Err(bad(format!("'{id}' existe déjà"))),
            (None, true) => return Err(Error::UnknownMember(id.0)),
        };
        // Adresse contrôlée (anti-SSRF) avant la moindre requête.
        body.validate()?;
        let timeout = Duration::from_secs(self.config.member_request_timeout_secs);
        let mut member = Member::from_manifest(&def, &library.credential, timeout);
        try_login(member.client_with_timeout(TRY_TIMEOUT), "La bibliothèque").await?;

        let (Credential::ApiKey(value) | Credential::Password(value)) = library.credential;
        managed.secrets.insert(env, value);
        member.disabled = match self.registry.get(&id).await {
            Some(old) => old.disabled,
            None => false,
        };
        if !member.disabled {
            // Elle vient de répondre ; le sondage dira ses capacités.
            member.status = MemberStatus::Degraded;
            // Avant le manifeste : en cas d'échec, rien n'est enregistré.
            self.store.set_disabled(&id, false).await?;
        }
        self.commit(&managed, Some(body))?;
        self.registry.put(member).await;
        let state = self.clone();
        tokio::spawn(async move {
            state.registry.refresh_health(&state.store).await;
            state.rescan_member(&id);
        });
        Ok(())
    }

    /// Essaie le compte d'un utilisateur sur sa bibliothèque de rattachement.
    async fn try_home(&self, home: &ManagedHome, password: &str) -> Result<()> {
        let id = MemberId(home.member.clone());
        let member = self.registry.get(&id).await;
        let member = member.ok_or(Error::UnknownMember(id.0))?;
        if member.disabled {
            return Err(bad(format!("'{}' est désactivée", member.id)));
        }
        let credential = Credential::Password(password.to_string());
        let client = member.client_as(&home.user, &credential);
        try_login(client, &format!("'{}'", member.id)).await
    }

    /// Crée un compte ; `home` : sa bibliothèque et son mot de passe là-bas.
    pub async fn create_account(
        &self,
        name: &str,
        password: &str,
        admin: bool,
        home: Option<(ManagedHome, String)>,
    ) -> Result<()> {
        let _lock = self.admin_lock.lock().await;
        check_name(name)?;
        check_new_password(password)?;
        if self.accounts().users.iter().any(|u| u.name == name) {
            return Err(bad(format!("le compte '{name}' existe déjà")));
        }
        let mut managed = self.managed()?;
        managed.users.push(ManagedUser {
            name: name.into(),
            password: password.into(),
            admin,
            home: None,
        });
        self.attach(managed, name, home).await
    }

    /// Change (ou retire) la bibliothèque de rattachement d'un compte.
    pub async fn change_home(&self, name: &str, home: Option<(ManagedHome, String)>) -> Result<()> {
        let _lock = self.admin_lock.lock().await;
        self.attach(self.managed()?, name, home).await
    }

    async fn attach(
        &self,
        mut managed: Managed,
        name: &str,
        home: Option<(ManagedHome, String)>,
    ) -> Result<()> {
        if let Some((home, password)) = &home {
            self.try_home(home, password).await?;
        }
        let (home, password) = home.unzip();
        if self.config.users.iter().any(|u| u.name == name) {
            managed.homes.insert(name.into(), home);
        } else {
            find(&mut managed, name)?.home = home;
        }
        match password {
            Some(password) => managed.secrets.insert(home_key(name), password),
            None => managed.secrets.remove(&home_key(name)),
        };
        self.commit(&managed, None)
    }

    /// Change le mot de passe d'un compte et ferme ses sessions.
    pub async fn change_password(&self, name: &str, password: &str) -> Result<()> {
        let _lock = self.admin_lock.lock().await;
        check_new_password(password)?;
        let mut managed = self.managed()?;
        find(&mut managed, name)?.password = password.into();
        self.commit(&managed, None)?;
        self.close_sessions(name);
        Ok(())
    }

    pub async fn delete_account(&self, name: &str) -> Result<()> {
        let _lock = self.admin_lock.lock().await;
        let mut managed = self.managed()?;
        find(&mut managed, name)?;
        managed.users.retain(|u| u.name != name);
        managed.secrets.remove(&home_key(name));
        self.commit(&managed, None)?;
        self.close_sessions(name);
        Ok(())
    }

    fn close_sessions(&self, name: &str) {
        self.sessions.close_user(name);
    }
}

fn find<'a>(managed: &'a mut Managed, name: &str) -> Result<&'a mut ManagedUser> {
    let user = managed.users.iter_mut().find(|u| u.name == name);
    user.ok_or_else(|| {
        bad(format!(
            "'{name}' n'est pas un compte créé ici : il se change dans config.toml"
        ))
    })
}
