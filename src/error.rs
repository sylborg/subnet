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
    #[error("membre inconnu : {0}")]
    UnknownMember(String),
    #[error("aucun membre sain disponible (tous les membres sont dégradés)")]
    NoHealthyMember,
    #[error("jeton de flux invalide ou expiré")]
    InvalidStreamToken,
    #[error("fonctionnalité non implémentée en v1 : {0}")]
    NotImplemented(&'static str),
    #[error("client OpenSubsonic : {0}")]
    Client(#[from] crate::client::ClientError),
    #[error("stockage : {0}")]
    Store(#[from] sqlx::Error),
    #[error("appel membre : {0}")]
    Http(#[from] reqwest::Error),
    #[error("io : {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let (status, code) = match &self {
            Error::Config(_) => (StatusCode::BAD_REQUEST, 0),
            Error::BadRequest(_) => (StatusCode::BAD_REQUEST, 10),
            // Code Subsonic 40 : mauvais username/password (ou apiKey invalide).
            Error::Unauthorized => (StatusCode::UNAUTHORIZED, 40),
            Error::UnknownMember(_) => (StatusCode::NOT_FOUND, 0),
            Error::NoHealthyMember => (StatusCode::SERVICE_UNAVAILABLE, 0),
            Error::InvalidStreamToken => (StatusCode::FORBIDDEN, 70),
            Error::NotImplemented(_) => (StatusCode::NOT_IMPLEMENTED, 0),
            Error::Client(_) | Error::Store(_) | Error::Http(_) => (StatusCode::BAD_GATEWAY, 0),
            Error::Io(_) => (StatusCode::INTERNAL_SERVER_ERROR, 0),
        };
        (
            status,
            axum::Json(subsonic::failed(code, &self.to_string())),
        )
            .into_response()
    }
}
