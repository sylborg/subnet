//! Authentification du client : token legacy (MD5+salt) ou apiKey OpenSubsonic.

use md5::{Digest, Md5};
use rand_core::{OsRng, RngCore};
use reqwest::RequestBuilder;

use super::API_KEY_HEADER;

#[derive(Debug, Clone)]
pub enum Auth {
    /// Auth legacy Subsonic : params `u`, `s`, `t = md5hex(password + salt)`.
    Token {
        user: String,
        salt: String,
        token: String,
    },
    /// Extension OpenSubsonic `apiKeyAuthentication` : envoyée en query param
    /// `apiKey` **et** en header `x-open-subsonic-api-key` (Navidrome lit le query
    /// param et refuse tout autre credential — notamment `u` — avec apiKey).
    ApiKey(String),
}

impl Auth {
    /// Auth token avec un salt aléatoire généré.
    pub fn token(user: impl Into<String>, password: impl Into<String>) -> Self {
        let mut salt = [0u8; 8];
        OsRng.fill_bytes(&mut salt);
        Self::token_with_salt(user, password, hex::encode(salt))
    }

    /// Auth token avec un salt fourni (utile pour les tests reproductibles).
    pub fn token_with_salt(
        user: impl Into<String>,
        password: impl Into<String>,
        salt: impl Into<String>,
    ) -> Self {
        let salt = salt.into();
        let token = md5_hex(format!("{}{}", password.into(), salt));
        Self::Token {
            user: user.into(),
            salt,
            token,
        }
    }

    /// Auth machine-à-machine par apiKey.
    pub fn api_key(key: impl Into<String>) -> Self {
        Self::ApiKey(key.into())
    }

    /// Paramètres de query apportés par l'auth (token ou apiKey).
    pub fn query_params(&self) -> Vec<(String, String)> {
        match self {
            Auth::Token { user, salt, token } => vec![
                ("u".to_string(), user.clone()),
                ("s".to_string(), salt.clone()),
                ("t".to_string(), token.clone()),
            ],
            Auth::ApiKey(key) => vec![("apiKey".to_string(), key.clone())],
        }
    }

    /// Headers apportés par l'auth (apiKey, pour les serveurs spec-only header).
    pub fn apply_headers(&self, req: RequestBuilder) -> RequestBuilder {
        match self {
            Auth::ApiKey(key) => req.header(API_KEY_HEADER, key),
            Auth::Token { .. } => req,
        }
    }
}

/// `md5hex(data)` — schéma d'auth token de l'API Subsonic.
///
/// MD5 est **imposé par le protocole Subsonic legacy** (`t = md5hex(password+salt)`)
/// : ce n'est pas un hash de stockage de mot de passe, et le client n'a aucun
/// choix d'algorithme face à un serveur Subsonic pur. Ne pas "corriger" en SHA :
/// le serveur refuserait le token (code 40).
pub fn md5_hex(data: impl AsRef<[u8]>) -> String {
    // NOSONAR (rust:S4790): MD5 requis par la spec Subsonic (auth token legacy),
    // pas un hash de sécurité local — faux positif.
    let mut hasher = Md5::new();
    hasher.update(data.as_ref());
    hex::encode(hasher.finalize())
}
