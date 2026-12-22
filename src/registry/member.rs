//! Membre du cluster (feuille) : endpoint, transport, compte de service.

use serde::{Deserialize, Serialize};

use crate::client::auth::Auth;
use crate::client::models::OpenSubsonicExtension;
use crate::client::OpenSubsonicClient;
use crate::domain::MemberId;
use crate::error::{Error, Result};

use super::manifest::{Credential, ManifestMember};
use super::status::MemberStatus;

/// Mode de transport du flux audio vers ce membre.
///
/// En v1, seul `Relay` est accepté : `Direct` (302 signée vers le membre) est
/// **refusé au chargement du manifeste** (issue #58 / SEC-N5) tant qu'aucun
/// membre ne vérifie le jeton HMAC signé côté membre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transport {
    /// Refusé au chargement en v1 (issue #58) : une 302 embarquerait le
    /// credential du compte de service dans l'URL remise au client.
    Direct,
    /// Flux relayé via le Hub (seul mode accepté en v1).
    Relay,
}

#[derive(Debug, Clone)]
pub struct Member {
    pub id: MemberId,
    pub url: String,
    pub transport: Transport,
    /// Compte de service exposé par le membre (périmètre réduit).
    pub service_user: String,
    /// Auth du compte de service : apiKey (membre OpenSubsonic) ou token
    /// legacy `u`/`s`/`t` (Subsonic pur, noyau 1.13+ sans extension).
    auth: Auth,
    /// Client HTTP vers ce membre (timeout de requête compris), partagé par
    /// tous les appels : les connexions (et leur poignée TLS) sont réutilisées.
    http: reqwest::Client,
    /// Client des flux (`stream`), **sans délai total** : un film dure plus
    /// que `request_timeout`, qui ne borne alors que l'attente des en-têtes.
    stream_http: reqwest::Client,
    pub request_timeout: std::time::Duration,
    /// Extensions OpenSubsonic annoncées (`getOpenSubsonicExtensions`).
    pub capabilities: Vec<OpenSubsonicExtension>,
    /// Statut de santé (issue #7, B3) : `up` / `degraded` / `down`.
    /// Un membre non encore sondé est `Down` (indisponible par défaut).
    pub status: MemberStatus,
    /// Désactivé par l'administrateur (ADR 0009) : ni sondé, ni scanné, ni
    /// sollicité.
    pub disabled: bool,
    /// `serverVersion` annoncé par le membre au dernier `ping` (issue #6).
    pub server_version: Option<String>,
}

impl Member {
    /// Construit un membre depuis sa déclaration du manifeste (signé et vérifié)
    /// et son credential résolu depuis l'environnement (issue #5, B1).
    pub fn from_manifest(
        def: &ManifestMember,
        credential: &Credential,
        request_timeout: std::time::Duration,
    ) -> Self {
        // apiKey prioritaire (auth machine-à-machine OpenSubsonic) ; sinon
        // token legacy calculé depuis le mot de passe du compte de service
        // (seule auth comprise par un serveur Subsonic pur).
        let auth = credential.auth(&def.service_user);
        Self {
            id: MemberId(def.id.clone()),
            url: def.url.trim_end_matches('/').to_string(),
            transport: def.transport,
            service_user: def.service_user.clone(),
            auth,
            http: OpenSubsonicClient::http_client(request_timeout),
            stream_http: OpenSubsonicClient::safe_http_client(),
            request_timeout,
            capabilities: Vec::new(),
            status: MemberStatus::Down,
            server_version: None,
            disabled: false,
        }
    }

    /// Client OpenSubsonic typé vers ce membre (auth du compte de service,
    /// timeout de requête explicite).
    pub fn client(&self) -> OpenSubsonicClient {
        OpenSubsonicClient::with_client(self.url.clone(), self.auth.clone(), self.http.clone())
    }

    /// Compte de service pour un flux : voir `stream_http`.
    pub fn stream_client(&self) -> OpenSubsonicClient {
        OpenSubsonicClient::with_client(
            self.url.clone(),
            self.auth.clone(),
            self.stream_http.clone(),
        )
    }

    /// Compte de service, avec un autre délai que celui des requêtes ordinaires.
    pub fn client_with_timeout(&self, timeout: std::time::Duration) -> OpenSubsonicClient {
        OpenSubsonicClient::with_timeout(self.url.clone(), self.auth.clone(), timeout)
    }

    /// Client vers ce membre avec un autre compte que le compte de service :
    /// le compte délégué d'un utilisateur sur sa bibliothèque de rattachement
    /// (ADR 0005).
    pub fn client_as(&self, user: &str, credential: &Credential) -> OpenSubsonicClient {
        OpenSubsonicClient::with_client(self.url.clone(), credential.auth(user), self.http.clone())
    }

    /// Le membre annonce-t-il l'extension OpenSubsonic `name` ?
    pub fn supports(&self, name: &str) -> bool {
        self.capabilities.iter().any(|e| e.name == name)
    }

    /// Le membre peut-il recevoir des requêtes ? (`down` est esquivé
    /// immédiatement, issue #7).
    pub fn is_available(&self) -> bool {
        !self.disabled && self.status.is_available()
    }
}

/// Validation anti-SSRF de l'URL d'un membre (issue #37) :
/// - `https://` accepté (tout hôte), sauf IP link-local / non spécifiée /
///   multicast (métadonnées cloud 169.254.169.254 incluse) ;
/// - `http://` toléré **uniquement en local** (loopback, IP privée RFC1918,
///   `*.local`/`*.lan`/`*.home.arpa`, hostname simple) — jamais vers un hôte
///   public en clair ;
/// - tout autre schéma refusé.
///
/// Note : cette validation porte sur la forme littérale de l'URL. Un nom de
/// domaine local peut théoriquement résoudre vers une IP interne (rebinding
/// DNS) : hors scope v1, le client Hub ne suit de toute façon aucune
/// redirection (voir `OpenSubsonicClient`).
pub(crate) fn validate_member_url(url: &str) -> Result<()> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|e| Error::Config(format!("url invalide '{url}': {e}")))?;
    if let Some(host) = parsed.host_str() {
        if let Some(ip) = host_ip(host) {
            if ip_is_forbidden(ip) {
                return Err(Error::Config(format!(
                    "adresse {ip} refusée (link-local/multicast/non spécifiée)"
                )));
            }
        }
    }
    match parsed.scheme() {
        "https" => Ok(()),
        "http" => match parsed.host_str() {
            Some(host) if is_local_host(host) => Ok(()),
            _ => Err(Error::Config(format!(
                "url '{url}' : http accepté uniquement vers une cible locale (loopback, IP privée, .local/.lan) — https requis sinon"
            ))),
        },
        other => Err(Error::Config(format!(
            "url '{url}' : schéma '{other}' refusé (https, ou http en local)"
        ))),
    }
}

/// Hôte considéré comme local : IP loopback/privée, `localhost`, suffixes
/// mDNS/locaux, ou hostname simple (sans point).
/// Parse un hôte littéral en IP (les IPv6 ont des crochets dans l'URL).
fn host_ip(host: &str) -> Option<std::net::IpAddr> {
    host.trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .ok()
}

fn is_local_host(host: &str) -> bool {
    if let Some(ip) = host_ip(host) {
        return ip_is_local(ip);
    }
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".lan")
        || h.ends_with(".home.arpa")
        || !h.contains('.')
}

/// IP jamais autorisée comme cible d'un membre (métadonnées cloud, etc.).
fn ip_is_forbidden(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v) => v.is_link_local() || v.is_unspecified() || v.is_multicast(),
        IpAddr::V6(v) => v.is_unicast_link_local() || v.is_unspecified() || v.is_multicast(),
    }
}

/// IP considérée comme locale (loopback ou privée RFC1918 / ULA fc00::/7).
fn ip_is_local(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v) => v.is_loopback() || v.is_private(),
        // Ipv6Addr n'a pas is_private : ULA = fc00::/7 (premier segment & 0xfe00 == 0xfc00).
        IpAddr::V6(v) => v.is_loopback() || (v.segments()[0] & 0xfe00) == 0xfc00,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::manifest::CredentialRef;

    fn def() -> ManifestMember {
        ManifestMember {
            id: "nas".to_string(),
            url: "https://nd.example.tld/".to_string(), // trailing slash à trim
            transport: Transport::Relay,
            service_user: "subnet".to_string(),
            contact: Some("ops@example.tld".to_string()),
            credential: CredentialRef::ApiKey {
                env: "SUBNET_TEST_NAS_API_KEY".to_string(),
            },
            notify: None,
        }
    }

    #[test]
    fn from_manifest_api_key_et_trim_url() {
        let m = Member::from_manifest(
            &def(),
            &Credential::ApiKey("cle-secrete".to_string()),
            std::time::Duration::from_secs(5),
        );
        assert_eq!(m.id, MemberId("nas".into()));
        assert_eq!(m.url, "https://nd.example.tld", "trailing slash trimmée");
        assert_eq!(m.transport, Transport::Relay);
        assert_eq!(m.service_user, "subnet");
        let params = m.auth.query_params();
        assert_eq!(
            params,
            vec![("apiKey".to_string(), "cle-secrete".to_string())]
        );
    }

    #[test]
    fn from_manifest_password_vers_token_legacy() {
        let d = def();
        let m = Member::from_manifest(
            &d,
            &Credential::Password("mot-de-passe".to_string()),
            std::time::Duration::from_secs(5),
        );
        // Auth token legacy u/s/t (seule auth d'un Subsonic pur 1.13+).
        let params = m.auth.query_params();
        let keys: Vec<&str> = params.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["u", "s", "t"]);
        assert_eq!(params[0].1, "subnet", "user = service_user du manifeste");
    }

    #[test]
    fn supports_reflete_les_capacites_annoncees() {
        let mut m = Member::from_manifest(
            &def(),
            &Credential::ApiKey("k".to_string()),
            std::time::Duration::from_secs(5),
        );
        assert!(!m.supports("lyrics"));
        m.capabilities = vec![OpenSubsonicExtension {
            name: "lyrics".to_string(),
            versions: vec![1],
        }];
        assert!(m.supports("lyrics"));
        assert!(!m.supports("transcoding"));
    }

    /// Deux appels successifs passent par la même connexion (sinon chaque
    /// pochette paie une poignée de main TLS).
    #[tokio::test]
    async fn les_appels_au_membre_reutilisent_la_connexion() {
        use axum::extract::ConnectInfo;
        use std::net::SocketAddr;
        use std::sync::{Arc, Mutex};

        let ports = Arc::new(Mutex::new(Vec::new()));
        let seen = ports.clone();
        let app =
            axum::Router::new().fallback(move |ConnectInfo(peer): ConnectInfo<SocketAddr>| {
                seen.lock().expect("mutex").push(peer.port());
                async { r#"{"subsonic-response":{"status":"ok","version":"1.16.1"}}"# }
            });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("écoute");
        let url = format!("http://{}", listener.local_addr().expect("adresse"));
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        });
        let member = Member::from_manifest(
            &ManifestMember { url, ..def() },
            &Credential::ApiKey("k".to_string()),
            std::time::Duration::from_secs(5),
        );
        for _ in 0..2 {
            member.client().call_raw("ping", &[]).await.expect("ping");
        }
        let ports = ports.lock().expect("mutex");
        assert_eq!(ports.len(), 2);
        assert_eq!(ports[0], ports[1], "même connexion attendue");
    }

    #[test]
    fn validate_member_url_cas_limites() {
        // https public accepté.
        assert!(validate_member_url("https://nd.example.tld").is_ok());
        // http public refusé.
        assert!(validate_member_url("http://example.com").is_err());
        // URL mal formée refusée.
        assert!(validate_member_url("pas une url").is_err());
        // Sans schéma refusé.
        assert!(validate_member_url("nd.example.tld").is_err());
    }
}
