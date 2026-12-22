use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::facade::subsonic;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("configuration invalide : {0}")]
    Config(String),
    #[error("requête invalide : {0}")]
    BadRequest(String),
    #[error("non autorisé : credentials invalides ou absents")]
    Unauthorized,
    /// Code Subsonic 50 : action non autorisée pour cet utilisateur.
    #[error("non autorisé : {0}")]
    Forbidden(String),
    #[error("bibliothèque de rattachement indisponible : {0}")]
    HomeUnavailable(String),
    #[error("membre inconnu : {0}")]
    UnknownMember(String),
    #[error("donnée introuvable : {0}")]
    DataNotFound(String),
    #[error("aucun membre sain disponible (tous les membres sont dégradés)")]
    NoHealthyMember,
    #[error("le membre n'a pas répondu à temps")]
    MemberTimeout,
    #[error("jeton de flux invalide ou expiré")]
    InvalidStreamToken,
    #[error("fonctionnalité non implémentée en v1 : {0}")]
    NotImplemented(&'static str),
    #[error("client OpenSubsonic : {0}")]
    Client(#[from] crate::client::ClientError),
    #[error("stockage : {0}")]
    Store(#[from] sea_orm::DbErr),
    #[error("appel membre : {0}")]
    Http(reqwest::Error),
    #[error("io : {0}")]
    Io(#[from] std::io::Error),
}

impl From<reqwest::Error> for Error {
    fn from(e: reqwest::Error) -> Self {
        // Issue #36 (N1) : même assainissement que ClientError — l'URL (query
        // comprise, donc potentiellement des credentials) est retirée de
        // l'erreur à la conversion.
        Error::Http(e.without_url())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, code, client_message) = match &self {
            // Erreurs « sûres » : le message ne contient aucun secret, il est
            // renvoyé tel quel au client.
            Error::Config(m) => (StatusCode::BAD_REQUEST, 0, m.clone()),
            Error::BadRequest(m) => (StatusCode::BAD_REQUEST, 10, m.clone()),
            // Code Subsonic 40 : mauvais username/password (ou apiKey invalide).
            Error::Unauthorized => (
                StatusCode::UNAUTHORIZED,
                40,
                "non autorisé : credentials invalides ou absents".into(),
            ),
            Error::Forbidden(m) => (StatusCode::FORBIDDEN, 50, format!("non autorisé : {m}")),
            Error::HomeUnavailable(m) => (
                StatusCode::SERVICE_UNAVAILABLE,
                0,
                format!("bibliothèque de rattachement indisponible : {m}"),
            ),
            Error::UnknownMember(m) => (StatusCode::NOT_FOUND, 0, format!("membre inconnu : {m}")),
            // Code Subsonic 70 : donnée introuvable (id inconnu de l'index).
            Error::DataNotFound(m) => (StatusCode::NOT_FOUND, 70, m.clone()),
            Error::NoHealthyMember => (
                StatusCode::SERVICE_UNAVAILABLE,
                0,
                "aucun membre sain disponible".into(),
            ),
            Error::MemberTimeout => (
                StatusCode::GATEWAY_TIMEOUT,
                0,
                "le membre n'a pas répondu à temps".into(),
            ),
            Error::InvalidStreamToken => (
                StatusCode::FORBIDDEN,
                70,
                "jeton de flux invalide ou expiré".into(),
            ),
            Error::NotImplemented(m) => (
                StatusCode::NOT_IMPLEMENTED,
                0,
                format!("fonctionnalité non implémentée en v1 : {m}"),
            ),
            // Erreur Subsonic renvoyée par un membre : on propage son code et
            // son message (aucun secret du Hub dedans).
            Error::Client(crate::client::ClientError::Subsonic { code, message }) => {
                (StatusCode::BAD_GATEWAY, *code, message.clone())
            }
            // Issue #36 (N1) : toute erreur interne (transport, stockage…)
            // peut contenir des détails internes — le détail part UNIQUEMENT
            // dans les logs, le client reçoit un message générique.
            internal @ (Error::Client(_) | Error::Store(_) | Error::Http(_)) => {
                tracing::warn!(error = %internal, "erreur interne du Hub");
                (StatusCode::BAD_GATEWAY, 0, "erreur interne du Hub".into())
            }
            internal @ Error::Io(_) => {
                tracing::warn!(error = %internal, "erreur interne du Hub");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    0,
                    "erreur interne du Hub".into(),
                )
            }
        };
        let mut resp =
            (status, axum::Json(subsonic::failed(code, &client_message))).into_response();
        resp.extensions_mut().insert(FailedRequest {
            code,
            detail: client_message,
        });
        resp
    }
}

/// Refus renvoyé au client (code et message Subsonic, déjà assainis), joint
/// à la réponse pour être tracé avec le chemin de la requête.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedRequest {
    pub code: i64,
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_refus_est_joint_a_la_reponse_pour_la_trace() {
        let resp = Error::Forbidden("lecture seule".into()).into_response();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            resp.extensions().get::<FailedRequest>(),
            Some(&FailedRequest {
                code: 50,
                detail: "non autorisé : lecture seule".into()
            })
        );
    }
}
