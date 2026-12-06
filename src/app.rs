//! État partagé entre les briques du Hub.

use std::sync::Arc;
use std::time::Duration;

use ed25519_dalek::SigningKey;

use crate::config::Config;
use crate::error::Result;
use crate::identity::IdentityManager;
use crate::index::scan::Scanner;
use crate::index::store::IndexStore;
use crate::query::engine::QueryEngine;
use crate::registry::Registry;
use crate::stream::router::StreamRouter;

/// État applicatif clonable, injecté dans les handlers de la facade.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    /// Brique 2.
    pub registry: Arc<Registry>,
    /// Brique 3.
    pub identity: Arc<IdentityManager>,
    /// Brique 4 (stockage de l'index global).
    pub store: Arc<IndexStore>,
    /// Brique 5.
    pub query: Arc<QueryEngine>,
    /// Brique 6.
    pub stream: Arc<StreamRouter>,
    scanner: Arc<Scanner>,
}

impl AppState {
    pub async fn build(config: Config) -> Result<Self> {
        let signing_key = SigningKey::from_bytes(&config.signing_key_bytes()?);
        let registry = Arc::new(Registry::from_config(&config, &signing_key)?);
        let identity = Arc::new(IdentityManager::from_config(&config));
        let store = IndexStore::connect(&config.database_url).await?;
        store.migrate().await?;
        let query = Arc::new(QueryEngine::new(store.clone()));
        let stream = Arc::new(StreamRouter::new(
            registry.clone(),
            config.stream_secret_bytes()?,
            Duration::from_secs(config.stream_token_ttl_secs),
        ));
        let scanner = Arc::new(Scanner::new(store.clone()));
        Ok(Self {
            config: Arc::new(config),
            registry,
            identity,
            store: Arc::new(store),
            query,
            stream,
            scanner,
        })
    }

    /// Scans périodiques des membres (alimentation de l'index global).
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

    /// Refresh post-scan demandé par un membre via `POST /notify`.
    pub fn trigger_rescan(&self) {
        let scanner = self.scanner.clone();
        let registry = self.registry.clone();
        tokio::spawn(async move {
            if let Err(e) = scanner.scan_all(&registry).await {
                tracing::warn!(error = %e, "rescan demandé par /notify en échec");
            }
        });
    }

    /// Scan immédiat de tous les membres sains (synchrone, utile en test
    /// et pour un futur endpoint d'admin).
    pub async fn scan_now(&self) -> Result<()> {
        self.scanner.scan_all(&self.registry).await
    }
}
