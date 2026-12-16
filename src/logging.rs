//! Initialisation du journal `tracing` (issue #22 / F1).
//!
//! - **Niveau configurable** : variable d'environnement `RUST_LOG` (filtre
//!   `EnvFilter`, ex. `info`, `subnet=debug`, `off` pour tout couper) ;
//! - **Format configurable** : `SUBNET_LOG_FORMAT=json` émet des logs JSON
//!   structurés (un objet par ligne : `level`, `message`, champs de
//!   l'événement aplatis — idéal pour un agrégateur de logs) ; défaut
//!   `pretty` (lisible en terminal).
//!
//! Utilisé par le binaire du Hub (`src/main.rs`) et par celui du stub de test.

/// Format de journal retenu pour la valeur de `SUBNET_LOG_FORMAT`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Pretty,
    Json,
}

/// Sélection du format, pure et testable sans installer de subscriber global :
/// `json` si demandé, `pretty` sinon (valeur inconnue tracée sur stderr,
/// repli `pretty`).
fn log_format(setting: Option<&str>) -> LogFormat {
    match setting {
        Some("json") => LogFormat::Json,
        Some("pretty") | None => LogFormat::Pretty,
        Some(other) => {
            eprintln!("SUBNET_LOG_FORMAT='{other}' inconnu : format 'pretty' utilisé");
            LogFormat::Pretty
        }
    }
}

/// Installe le subscriber global. À appeler une seule fois, au démarrage.
pub fn init() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    match log_format(std::env::var("SUBNET_LOG_FORMAT").ok().as_deref()) {
        LogFormat::Json => {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .json()
                // Champs de l'événement aplatis à la racine de l'objet JSON
                // (message, metric, latency_ms…) : plus simple à agréger.
                .flatten_event(true)
                .with_ansi(false)
                .init();
        }
        LogFormat::Pretty => {
            tracing_subscriber::fmt().with_env_filter(filter).init();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sélection du format : json demandé, pretty explicite, valeur inconnue
    /// (repli pretty + trace stderr), variable absente (défaut pretty).
    #[test]
    fn log_format_selon_la_variable() {
        assert_eq!(log_format(Some("json")), LogFormat::Json);
        assert_eq!(log_format(Some("pretty")), LogFormat::Pretty);
        assert_eq!(log_format(Some("yaml")), LogFormat::Pretty);
        assert_eq!(log_format(None), LogFormat::Pretty);
    }
}
