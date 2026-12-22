//! Client OpenSubsonic typé et réutilisable (spec 1.16.1 + extensions).
//!
//! Socle de la brique Hub : toute communication avec un serveur membre passe
//! par [`OpenSubsonicClient`]. Aucun détail d'implémentation hors spec n'est
//! exploité (serveurs cibles : Navidrome, Gonic, Airsonic-Advanced, Ampache…).
//!
//! Deux modes d'auth :
//! - [`Auth::Token`] : auth legacy Subsonic (`u` + `s` + `t = md5(password+salt)`)
//! - [`Auth::ApiKey`] : extension OpenSubsonic `apiKeyAuthentication`
//!   (paramètre query `apiKey` — seule forme définie par la spec, aucun header)
//!
//! **Anti-SSRF (issue #37)** : le client HTTP du Hub ne suit **jamais** les
//! redirections (`redirect::Policy::none()`) et toute réponse 3xx d'un membre
//! est refusée ([`ClientError::RedirectRefused`]) — un membre compromis ne
//! peut pas faire interroger au Hub des adresses internes (169.254.169.254,
//! admin local…) ni exfiltrer de credentials via une redirection.

pub mod auth;
pub mod models;

use std::fmt;

use serde::de::{self, DeserializeOwned};
use serde::Deserialize;

use auth::Auth;
use models::*;

/// Version de l'API demandée dans le paramètre `v`.
pub const API_VERSION: &str = "1.16.1";

/// Codes d'erreur standard de l'API Subsonic.
pub mod error_codes {
    pub const GENERIC: i64 = 0;
    pub const REQUIRED_PARAM: i64 = 10;
    pub const OUTDATED_CLIENT: i64 = 20;
    pub const WRONG_CREDENTIALS: i64 = 40;
    pub const NOT_AUTHORIZED: i64 = 50;
    pub const TRIAL_OVER: i64 = 60;
    pub const DATA_NOT_FOUND: i64 = 70;
}

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("erreur Subsonic code {code} : {message}")]
    Subsonic { code: i64, message: String },
    #[error("HTTP {0}")]
    HttpStatus(reqwest::StatusCode),
    #[error("transport : {0}")]
    Http(reqwest::Error),
    #[error(
        "redirection {0} refusée (anti-SSRF) : le Hub ne suit jamais les redirections d'un membre"
    )]
    RedirectRefused(reqwest::StatusCode),
    #[error("décodage de la réponse : {0}")]
    Decode(#[from] serde_json::Error),
}

impl From<reqwest::Error> for ClientError {
    fn from(e: reqwest::Error) -> Self {
        // Issue #36 (N1) : l'URL de la requête — query comprise — peut porter
        // des credentials du compte de service (apiKey, token u/s/t). Elle est
        // retirée ici, à la conversion : l'erreur ne contient plus jamais ni
        // l'URL ni le secret, donc ni les logs ni une éventuelle réponse au
        // client ne peuvent les fuiter.
        ClientError::Http(e.without_url())
    }
}

pub type Result<T> = std::result::Result<T, ClientError>;

/// Statut de l'enveloppe `subsonic-response`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    Failed,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Status::Ok => "ok",
            Status::Failed => "failed",
        })
    }
}

/// Corps d'erreur Subsonic : `{"code": 70, "message": "..."}`.
#[derive(Debug, Clone, Deserialize)]
pub struct SubsonicError {
    pub code: i64,
    pub message: String,
}

/// Enveloppe standard `{"subsonic-response": {...}}`, payload typé `T`.
#[derive(Debug)]
pub struct SubsonicResponse<T> {
    pub status: Status,
    pub version: String,
    pub error: Option<SubsonicError>,
    pub data: Option<T>,
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for SubsonicResponse<T> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Envelope {
            #[serde(rename = "subsonic-response")]
            body: serde_json::Map<String, serde_json::Value>,
        }
        let mut body = Envelope::deserialize(d)?.body;
        let status = body
            .remove("status")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let status = match status.as_str() {
            "ok" => Status::Ok,
            "failed" => Status::Failed,
            other => return Err(de::Error::custom(format!("status inconnu '{other}'"))),
        };
        let version = body
            .remove("version")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        let error = match body.remove("error") {
            Some(v) => Some(SubsonicError::deserialize(v).map_err(de::Error::custom)?),
            None => None,
        };
        // Payload restant : désérialisé seulement si `status == "ok"`. Sur un
        // `failed` (ex. endpoint inconnu d'un Subsonic pur), le payload est
        // absent — ne pas tenter de le décoder, l'erreur Subsonic suffit.
        let data = if status == Status::Ok {
            Some(T::deserialize(serde_json::Value::Object(body)).map_err(de::Error::custom)?)
        } else {
            None
        };
        Ok(SubsonicResponse {
            status,
            version,
            error,
            data,
        })
    }
}

/// Client typé de l'API OpenSubsonic d'un serveur membre.
#[derive(Clone)]
pub struct OpenSubsonicClient {
    base_url: String,
    auth: Auth,
    http: reqwest::Client,
    client_name: String,
    api_version: String,
}

/// **Métrique client** (issue #22 / F1) : un événement `client.call` par
/// appel membre (JSON ou binaire), avec sa latence et son statut HTTP —
/// `target` = URL racine du membre, jamais la query (elle porte l'auth du
/// compte de service). Factorisé ici : les deux sites d'appel (`call`,
/// `binary`) partagent la même métrique.
///
/// Niveaux : un appel **réussi** (HTTP 2xx) est tracé en `debug` — à INFO, le
/// scan d'un gros membre noierait le journal ; un échec (HTTP non 2xx ou
/// transport) est tracé en `warn`.
///
/// NB : macros volontairement **mono-ligne** (avec sigil `%`) : en multi-ligne,
/// llvm-cov attribue des compteurs nuls aux lignes d'arguments, que SonarCloud
/// compte comme des lignes non couvertes (régression de couverture observed
/// sur #97).
fn log_call(
    path: &str,
    base_url: &str,
    start: std::time::Instant,
    outcome: std::result::Result<u16, &reqwest::Error>,
) {
    let latency_ms = start.elapsed().as_millis() as u64;
    match outcome {
        Ok(status) if (200..300).contains(&status) => {
            tracing::debug!(metric = "client.call", endpoint = path, target = %base_url, status, latency_ms, "appel membre")
        }
        Ok(status) => {
            tracing::warn!(metric = "client.call", endpoint = path, target = %base_url, status, latency_ms, "appel membre en échec (HTTP)")
        }
        Err(e) => {
            tracing::warn!(metric = "client.call", endpoint = path, target = %base_url, latency_ms, error = %e, "appel membre en échec (transport)")
        }
    }
}

/// Erreur Subsonic (`status: "failed"`) renvoyée par un membre : tracée en
/// `warn` avec le code et le message — ces erreurs (ex. code 40, 70, endpoint
/// inconnu d'un Subsonic pur) arrivaient sinon en silence, noyées dans les
/// `client.call` de succès. Jamais la query : elle porte l'auth du compte de
/// service (invariant §3).
fn log_subsonic_error(path: &str, base_url: &str, code: i64, message: &str) {
    tracing::warn!(metric = "client.call", endpoint = path, target = %base_url, code, error_message = %message, "erreur Subsonic renvoyée par le membre")
}

impl OpenSubsonicClient {
    pub fn new(base_url: impl Into<String>, auth: Auth) -> Self {
        Self::with_client(base_url, auth, Self::safe_http_client())
    }

    /// Client HTTP du Hub : **aucune redirection suivie** (anti-SSRF, #37).
    pub(crate) fn safe_http_client() -> reqwest::Client {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    }

    /// Client HTTP à timeout de requête, à partager entre les appels (pool de
    /// connexions) ; aucune redirection suivie (#37).
    pub(crate) fn http_client(timeout: std::time::Duration) -> reqwest::Client {
        reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .build()
            .unwrap_or_else(|_| Self::safe_http_client())
    }

    /// Client avec un timeout de requête explicite (évite d'attendre
    /// indéfiniment un membre qui ne répond plus).
    pub fn with_timeout(
        base_url: impl Into<String>,
        auth: Auth,
        timeout: std::time::Duration,
    ) -> Self {
        Self::with_client(base_url, auth, Self::http_client(timeout))
    }

    pub fn with_client(base_url: impl Into<String>, auth: Auth, http: reqwest::Client) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            auth,
            http,
            client_name: format!("subnet/{}", env!("CARGO_PKG_VERSION")),
            api_version: API_VERSION.to_string(),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn base_query(&self) -> Vec<(String, String)> {
        let mut q = vec![
            ("v".to_string(), self.api_version.clone()),
            ("c".to_string(), self.client_name.clone()),
            ("f".to_string(), "json".to_string()),
        ];
        q.extend(self.auth.query_params());
        q
    }

    /// Appel JSON enveloppé d'un endpoint `/rest/<path>`.
    async fn call<T: DeserializeOwned>(&self, path: &str, extra: &[(&str, String)]) -> Result<T> {
        let url = format!("{}/rest/{}", self.base_url, path);
        let mut query = self.base_query();
        query.extend(extra.iter().map(|(k, v)| (k.to_string(), v.clone())));
        let req = self.http.get(&url).query(&query);
        // **Métrique client** (issue #22 / F1) : voir [`log_call`].
        let start = std::time::Instant::now();
        // URL retirée avant toute trace : elle porte les credentials (#36).
        let resp = req.send().await.map_err(reqwest::Error::without_url);
        log_call(
            path,
            &self.base_url,
            start,
            resp.as_ref().map(|r| r.status().as_u16()),
        );
        let resp = resp?;
        // Anti-SSRF (#37) : une redirection d'un membre n'est jamais suivie
        // ni transmise telle quelle — refus propre.
        if resp.status().is_redirection() {
            return Err(ClientError::RedirectRefused(resp.status()));
        }
        if !resp.status().is_success() {
            return Err(ClientError::HttpStatus(resp.status()));
        }
        let body = resp.bytes().await?;
        let parsed: SubsonicResponse<T> = serde_json::from_slice(&body)?;
        match parsed.status {
            Status::Ok => parsed.data.ok_or_else(|| ClientError::Subsonic {
                code: error_codes::GENERIC,
                message: "réponse ok sans payload".into(),
            }),
            Status::Failed => {
                let e = parsed.error.unwrap_or(SubsonicError {
                    code: error_codes::GENERIC,
                    message: "erreur inconnue".into(),
                });
                log_subsonic_error(path, &self.base_url, e.code, &e.message);
                Err(ClientError::Subsonic {
                    code: e.code,
                    message: e.message,
                })
            }
        }
    }

    /// Appel JSON brut : retourne le payload `data` de l'enveloppe (Value).
    /// Utilisé par la facade pour proxier un endpoint vers un membre en
    /// réécrivant seulement les identifiants (aucune autre altération).
    pub async fn call_raw(
        &self,
        path: &str,
        extra: &[(String, String)],
    ) -> Result<serde_json::Value> {
        let extra_ref: Vec<(&str, String)> =
            extra.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        self.call::<serde_json::Value>(path, &extra_ref).await
    }

    /// Appel binaire (stream, cover art) : pas d'enveloppe JSON.
    /// Rendu public pour le proxy de la facade (`getCoverArt`).
    pub async fn fetch_binary(
        &self,
        path: &str,
        extra: &[(&str, String)],
        range: Option<&str>,
    ) -> Result<reqwest::Response> {
        self.binary(path, extra, range).await
    }

    async fn binary(
        &self,
        path: &str,
        extra: &[(&str, String)],
        range: Option<&str>,
    ) -> Result<reqwest::Response> {
        let url = format!("{}/rest/{}", self.base_url, path);
        let mut query = self.base_query();
        query.extend(extra.iter().map(|(k, v)| (k.to_string(), v.clone())));
        // Un flux binaire ne demande pas f=json, mais le garder ne change rien côté spec.
        let mut req = self.http.get(&url).query(&query);
        if let Some(range) = range {
            req = req.header(reqwest::header::RANGE, range);
        }
        // Métrique client (issue #22) : idem `call`, pour les flux binaires.
        let start = std::time::Instant::now();
        // URL retirée avant toute trace : elle porte les credentials (#36).
        let resp = req.send().await.map_err(reqwest::Error::without_url);
        log_call(
            path,
            &self.base_url,
            start,
            resp.as_ref().map(|r| r.status().as_u16()),
        );
        let resp = resp?;
        let status = resp.status();
        // Anti-SSRF (#37) : idem, aucune redirection suivie.
        if status.is_redirection() {
            return Err(ClientError::RedirectRefused(status));
        }
        let is_json = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|ct| ct.contains("json"))
            .unwrap_or(false);
        if is_json {
            // Un endpoint binaire qui répond en JSON a renvoyé une erreur Subsonic.
            let body = resp.bytes().await?;
            return match serde_json::from_slice::<SubsonicResponse<serde_json::Value>>(&body) {
                Ok(parsed) if parsed.status == Status::Failed => {
                    let e = parsed.error.unwrap_or(SubsonicError {
                        code: error_codes::GENERIC,
                        message: "erreur inconnue".into(),
                    });
                    log_subsonic_error(path, &self.base_url, e.code, &e.message);
                    Err(ClientError::Subsonic {
                        code: e.code,
                        message: e.message,
                    })
                }
                Ok(_) => Err(ClientError::Subsonic {
                    code: error_codes::GENERIC,
                    message: "réponse JSON inattendue sur un endpoint binaire".into(),
                }),
                Err(e) => Err(ClientError::Decode(e)),
            };
        }
        if !status.is_success() {
            return Err(ClientError::HttpStatus(status));
        }
        Ok(resp)
    }

    // --- Endpoints couverts (critères d'acceptation de l'issue A1) ---

    /// `ping` : santé + version du serveur.
    pub async fn ping(&self) -> Result<Ping> {
        self.call("ping.view", &[]).await
    }

    /// `getArtists` : liste des artistes (index alphabétique).
    pub async fn get_artists(&self) -> Result<Artists> {
        #[derive(Deserialize)]
        struct Payload {
            artists: Artists,
        }
        Ok(self.call::<Payload>("getArtists.view", &[]).await?.artists)
    }

    /// `getArtist` : détail d'un artiste + ses albums (noyau, utilisé par le scan).
    pub async fn get_artist(&self, id: &str) -> Result<ArtistDetail> {
        #[derive(Deserialize)]
        struct Payload {
            artist: ArtistDetail,
        }
        Ok(self
            .call::<Payload>("getArtist.view", &[("id", id.to_string())])
            .await?
            .artist)
    }

    /// `getAlbum` : détail d'un album + ses morceaux (noyau, utilisé par le scan).
    pub async fn get_album(&self, id: &str) -> Result<AlbumDetail> {
        #[derive(Deserialize)]
        struct Payload {
            album: AlbumDetail,
        }
        Ok(self
            .call::<Payload>("getAlbum.view", &[("id", id.to_string())])
            .await?
            .album)
    }

    /// `getAlbumList2` : liste d'albums selon un critère.
    pub async fn get_album_list2(
        &self,
        list_type: AlbumListType,
        size: u32,
        offset: u32,
    ) -> Result<AlbumList2> {
        #[derive(Deserialize)]
        struct Payload {
            #[serde(rename = "albumList2")]
            list: AlbumList2,
        }
        Ok(self
            .call::<Payload>(
                "getAlbumList2.view",
                &[
                    ("type", list_type.as_str().to_string()),
                    ("size", size.to_string()),
                    ("offset", offset.to_string()),
                ],
            )
            .await?
            .list)
    }

    /// `search3` : recherche artistes/albums/morceaux.
    pub async fn search3(
        &self,
        query: &str,
        artist_count: u32,
        album_count: u32,
        song_count: u32,
    ) -> Result<SearchResult3> {
        #[derive(Deserialize)]
        struct Payload {
            #[serde(rename = "searchResult3")]
            result: SearchResult3,
        }
        Ok(self
            .call::<Payload>(
                "search3.view",
                &[
                    ("query", query.to_string()),
                    ("artistCount", artist_count.to_string()),
                    ("albumCount", album_count.to_string()),
                    ("songCount", song_count.to_string()),
                ],
            )
            .await?
            .result)
    }

    /// `stream` : flux audio d'un morceau (réponse binaire streamée).
    /// Forme canonique spec : `/rest/stream?id=...` (et non path param).
    pub async fn stream(&self, id: &str, range: Option<&str>) -> Result<reqwest::Response> {
        self.stream_with(id, &[], range).await
    }

    /// `stream` avec paramètres additionnels forwardés tels quels au membre
    /// (`maxBitRate`, `format`, `timeOffset`, `size`, `estimateContentLength`,
    /// `converted` — transcodage demandé par le client final).
    pub async fn stream_with(
        &self,
        id: &str,
        extra: &[(&str, String)],
        range: Option<&str>,
    ) -> Result<reqwest::Response> {
        let mut params: Vec<(&str, String)> = vec![("id", id.to_string())];
        params.extend(extra.iter().map(|(k, v)| (*k, v.clone())));
        self.binary("stream", &params, range).await
    }

    /// `download` : le fichier d'origine, sans transcodage (binaire).
    pub async fn download(&self, id: &str, range: Option<&str>) -> Result<reqwest::Response> {
        self.binary("download", &[("id", id.to_string())], range)
            .await
    }

    /// `getCoverArt` : image de couverture (binaire). Forme canonique : `/rest/getCoverArt?id=...`.
    pub async fn get_cover_art(&self, id: &str, size: Option<u32>) -> Result<Vec<u8>> {
        let mut extra: Vec<(&str, String)> = vec![("id", id.to_string())];
        if let Some(s) = size {
            extra.push(("size", s.to_string()));
        }
        let resp = self.binary("getCoverArt", &extra, None).await?;
        Ok(resp.bytes().await?.to_vec())
    }

    /// `getOpenSubsonicExtensions` : capacités annoncées par le serveur.
    pub async fn get_open_subsonic_extensions(&self) -> Result<Vec<OpenSubsonicExtension>> {
        #[derive(Deserialize)]
        struct Extensions {
            #[serde(rename = "openSubsonicExtensions")]
            extensions: Vec<OpenSubsonicExtension>,
        }
        Ok(self
            .call::<Extensions>("getOpenSubsonicExtensions.view", &[])
            .await?
            .extensions)
    }
}

// NB : aucune méthode de construction d'URL signée (`stream_url`,
// `cover_art_url`…) n'existe ici : en v1 le flux passe exclusivement par
// relais via le Hub (issue #58 / SEC-N5) — une 302 embarquerait le
// credential du compte de service dans l'URL remise au client (jeton
// perpétuel, interdit par les invariants §2/§3). La 302 signée (jeton HMAC
// court vérifié côté membre, `stream::token::StreamToken`) reviendra quand
// un membre saura vérifier ce jeton.
