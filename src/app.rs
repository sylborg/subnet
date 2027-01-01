//! État partagé entre les briques du Hub.

use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crate::accounts::{Accounts, Managed};
use crate::config::Config;
use crate::error::Result;
use crate::facade::admin::Sessions;
use crate::facade::shared::SharedListCache;
use crate::index::scan::Scanner;
use crate::index::store::IndexStore;
use crate::query::engine::QueryEngine;
use crate::registry::manifest::SignedManifest;
use crate::registry::Registry;
use crate::stream::cover_cache::CoverCache;
use crate::stream::router::StreamRouter;

/// État applicatif clonable, injecté dans les handlers de la facade.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    /// Brique 2.
    pub registry: Arc<Registry>,
    /// Brique 3 : comptes en vigueur (configuration et `/admin`).
    pub(crate) accounts: Arc<RwLock<Arc<Accounts>>>,
    /// Brique 4 (stockage de l'index global).
    pub store: Arc<IndexStore>,
    /// Brique 5.
    pub query: Arc<QueryEngine>,
    /// Brique 6.
    pub stream: Arc<StreamRouter>,
    /// Pochettes en mémoire.
    pub covers: Arc<CoverCache>,
    /// Classements communs en cache (ADR 0008).
    pub shared_lists: Arc<SharedListCache>,
    scanner: Arc<Scanner>,
    /// Sérialise les actions d'administration (ADR 0009).
    pub(crate) admin_lock: Arc<tokio::sync::Mutex<()>>,
    /// Sessions de l'interface d'administration (ADR 0009).
    pub(crate) sessions: Arc<Sessions>,
}

impl AppState {
    pub async fn build(config: Config) -> Result<Self> {
        // Manifeste de cluster v1 (issue #5) : chargé, signature HMAC vérifiée,
        // schéma validé (refus intégral si invalide), credentials résolus depuis
        // l'environnement — aucun credential en clair dans le dépôt.
        let manifest_secret = config.manifest_secret_bytes()?;
        let signed = SignedManifest::load(Path::new(&config.manifest_path), &manifest_secret)?;
        let managed = Managed::load(Path::new(&config.manifest_path))?;
        let resolved = signed.resolve_members_with(&managed.secrets)?;
        let timeout = Duration::from_secs(config.member_request_timeout_secs);
        let registry = Arc::new(Registry::from_resolved(signed, &resolved, timeout)?);
        // Issue #76 (E5) : bibliothèques de rattachement des utilisateurs —
        // home_member doit être un membre du manifeste vérifié (rejet au
        // chargement sinon), credential délégué résolu depuis l'env.
        let accounts = Accounts::new(&config.users, &managed, &resolved)?;
        let store = IndexStore::connect(&config.database_url).await?;
        store.migrate().await?;
        // Issue #54 (C7, invariant §5 « pas d'orphelines ») : au démarrage,
        // purge des entrées des membres absents du manifeste chargé.
        let member_ids: Vec<crate::domain::MemberId> = registry
            .members()
            .await
            .iter()
            .map(|m| m.id.clone())
            .collect();
        let purged = store.purge_absent_members(&member_ids).await?;
        if purged > 0 {
            tracing::info!(
                purged,
                "entrées orphelines purgées au démarrage (membres absents du manifeste)"
            );
        }
        // ADR 0009 : bibliothèques désactivées par l'administrateur.
        for id in store.disabled_members().await? {
            registry.set_disabled(&id, true).await;
            store.set_hidden(&id, true);
        }
        // Issue #11 (C3) : politique de sélection de l'instance source,
        // parsée/validée au chargement de la config.
        let policy = config.source_policy()?;
        let query = Arc::new(QueryEngine::new(store.clone(), registry.clone(), policy));
        // v1 : relais uniquement (issue #58 / SEC-N5) — le routeur n'a plus
        // besoin du secret/TTL des jetons : la 302 signée reviendra quand un
        // membre saura vérifier le jeton HMAC (config `stream_token_*` alors
        // de nouveau utilisée).
        let stream = Arc::new(StreamRouter::new(registry.clone()));
        let scanner = Arc::new(Scanner::new(store.clone()));
        Ok(Self {
            config: Arc::new(config),
            registry,
            accounts: Arc::new(RwLock::new(Arc::new(accounts))),
            store: Arc::new(store),
            query,
            stream,
            covers: Arc::default(),
            shared_lists: Arc::default(),
            scanner,
            admin_lock: Arc::default(),
            sessions: Arc::default(),
        })
    }

    /// Comptes en vigueur au moment de l'appel.
    pub fn accounts(&self) -> Arc<Accounts> {
        let accounts = self.accounts.read().unwrap_or_else(|e| e.into_inner());
        Arc::clone(&accounts)
    }

    pub(crate) fn set_accounts(&self, accounts: Accounts) {
        *self.accounts.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(accounts);
    }

    /// **Sondage de santé continu** (issue #7, B3) : `ping` + découverte des
    /// capacités à intervalle régulier (`health_check_interval_secs`, défaut
    /// 30 s), indépendant du scan. Chaque sonde met à jour le statut
    /// (`up`/`degraded`/`down`) en mémoire — la bascule `down` est immédiate,
    /// les requêtes esquivent aussitôt le membre — et persiste le profil.
    pub fn spawn_health_checks(&self) {
        let registry = self.registry.clone();
        let store = self.store.clone();
        let interval = Duration::from_secs(self.config.health_check_interval_secs);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            loop {
                ticker.tick().await;
                registry.refresh_health(&store).await;
            }
        });
    }

    /// Scans périodiques des membres (alimentation de l'index global).
    /// Le statut des membres est maintenu à jour par [`Self::spawn_health_checks`] ;
    /// le scan ne touche que les membres disponibles.
    pub fn spawn_periodic_scan(&self) {
        let scanner = self.scanner.clone();
        let registry = self.registry.clone();
        let interval = Duration::from_secs(self.config.scan_interval_secs);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            loop {
                ticker.tick().await;
                if let Err(e) = scanner.scan_all(&registry).await {
                    tracing::warn!(error = %e, "scan périodique en échec");
                }
            }
        });
    }

    /// Ré-index **ciblé** demandé par un membre via `POST /notify` (issue #8,
    /// B4) : seul le membre notifié est rescanné, et seulement s'il est
    /// disponible (`down` → acquitté mais sauté). Idempotent : deux appels
    /// lancent le même rescan incrémental (upsert + purge par génération en
    /// fin de scan, issue #9 / #52).
    pub fn rescan_member(&self, member: &crate::domain::MemberId) {
        let scanner = self.scanner.clone();
        let registry = self.registry.clone();
        let id = member.clone();
        tokio::spawn(async move {
            match registry.get(&id).await {
                Some(m) if m.is_available() => {
                    if let Err(e) = scanner.scan_member(&m).await {
                        tracing::warn!(member = %id, error = %e, "rescan ciblé /notify en échec");
                    }
                    if let Err(e) = scanner.forget_if_removed(&registry, &id).await {
                        tracing::warn!(member = %id, error = %e, "purge du membre retiré en échec");
                    }
                }
                Some(_) => {
                    tracing::info!(member = %id, "rescan /notify : membre down, sauté");
                }
                None => {
                    tracing::warn!(member = %id, "rescan /notify : membre inconnu du registre");
                }
            }
        });
    }

    /// Scan immédiat de tous les membres sains (synchrone, utile en test
    /// et pour un futur endpoint d'admin).
    pub async fn scan_now(&self) -> Result<()> {
        self.scanner.scan_all(&self.registry).await
    }

    /// Scan synchrone d'un **seul** membre (CLI `subnet rescan <membre>`,
    /// issue #23 / F2) : retourne le nombre d'entrées indexées, ou `None`
    /// si le membre est connu mais indisponible (`down` → esquivé).
    /// Membre inconnu → [`Error::UnknownMember`].
    pub async fn scan_member_now(&self, member: &crate::domain::MemberId) -> Result<Option<usize>> {
        match self.registry.get(member).await {
            Some(m) if m.is_available() => Ok(Some(self.scanner.scan_member(&m).await?)),
            Some(_) => Ok(None),
            None => Err(crate::error::Error::UnknownMember(member.0.clone())),
        }
    }
}
