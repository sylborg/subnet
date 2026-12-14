//! Routes de la facade OpenSubsonic (`/rest/*`) + endpoint de fédération `/notify`.
//!
//! v1 (profondeur 1) : les endpoints noyau sont acheminés vers les membres
//! sains (proxy + réécriture des IDs en IDs composés, cf. [`super::proxy`]) ;
//! `stream`/`download` passent par le routeur de flux (302 signée / relais).
//!
//! **Authentification** (issue #35) : toutes les routes `/rest/*` exigent un
//! client authentifié (apiKey ou token legacy `u`/`s`/`t`, vérifié par
//! [`crate::identity::IdentityManager`]) — middleware [`require_auth`].

use std::collections::HashMap;

use axum::body::Body;
use axum::extract::{FromRequestParts, OriginalUri, Path, Query, Request, State};
use axum::handler::Handler;
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post, MethodRouter};
use axum::Router;
use serde_json::{json, Value};

use crate::app::AppState;
use crate::domain::{ComposedId, MemberId};
use crate::error::{Error, Result};
use crate::identity::HubUser;
use crate::registry::member::Member;
use crate::stream::router::StreamDecision;

use super::from_index;
use super::proxy;
use super::subsonic;

pub fn router(state: AppState) -> Router {
    // Toutes les routes `/rest/*` passent par le middleware d'authentification
    // (issue #35) : aucun endpoint de la facade n'est servi sans credentials
    // valides. `/notify` (fédération inter-serveurs, issue #8) est hors de ce
    // périmètre mais a sa propre authentification (token du manifeste).
    let api = Router::new()
        .route("/rest/ping", rest(ping))
        .route("/rest/ping.view", rest(ping))
        .route("/rest/getLicense", rest(get_license))
        .route("/rest/getLicense.view", rest(get_license))
        .route(
            "/rest/getOpenSubsonicExtensions",
            rest(open_subsonic_extensions),
        )
        .route(
            "/rest/getOpenSubsonicExtensions.view",
            rest(open_subsonic_extensions),
        )
        .route("/rest/getArtists", rest(get_artists))
        .route("/rest/getArtists.view", rest(get_artists))
        .route("/rest/getArtist", rest(get_artist))
        .route("/rest/getArtist.view", rest(get_artist))
        .route("/rest/getAlbumList", rest(get_album_list))
        .route("/rest/getAlbumList.view", rest(get_album_list))
        .route("/rest/getAlbumList2", rest(get_album_list))
        .route("/rest/getAlbumList2.view", rest(get_album_list))
        .route("/rest/getAlbum", rest(get_album))
        .route("/rest/getAlbum.view", rest(get_album))
        .route("/rest/search3", rest(search3))
        .route("/rest/search3.view", rest(search3))
        .route("/rest/stream", rest(stream))
        .route("/rest/stream/{id}", rest(stream_by_id))
        // v1 : download = stream
        .route("/rest/download/{id}", rest(stream_by_id))
        .route("/rest/getCoverArt", rest(cover_art))
        .route("/rest/getCoverArt.view", rest(cover_art))
        .route("/rest/getCoverArt/{id}", rest(cover_art_by_id))
        .route("/rest/getLyrics", rest(get_lyrics))
        .route("/rest/getLyrics.view", rest(get_lyrics))
        .route("/rest/getLyricsBySongId", rest(get_lyrics_by_song_id))
        .route("/rest/getLyricsBySongId.view", rest(get_lyrics_by_song_id))
        // Toute route `/rest/*` inconnue répond en JSON Subsonic propre
        // (erreur code 0) et non en 404 HTML illisible pour les clients.
        // NB axum 0.8 : route_layer ne couvre PAS le fallback -> le
        // middleware require_auth est appliqué explicitement au fallback
        // (401 sans credentials, comme les autres routes).
        .fallback_service(
            axum::routing::any(rest_unknown)
                .layer(middleware::from_fn_with_state(state.clone(), require_auth)),
        )
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth))
        // formPost : appliqué après (donc autour de) require_auth, pour que
        // les credentials passés dans le corps soient vus par l'auth.
        .layer(middleware::from_fn(form_post_to_query));
    Router::new()
        .merge(api)
        .route("/notify", post(notify))
        .with_state(state)
}

/// Route `/rest/*` : GET, ou POST pour l'extension OpenSubsonic `formPost`
/// (ré-annoncée par la facade dès qu'un membre sain l'annonce).
fn rest<H, T>(handler: H) -> MethodRouter<AppState>
where
    H: Handler<T, AppState>,
    T: 'static,
{
    get(handler.clone()).post(handler)
}

/// Taille max du corps d'un POST `formPost` : les paramètres Subsonic des
/// endpoints exposés tiennent largement dans 64 Kio.
const FORM_POST_MAX_BYTES: usize = 64 * 1024;

/// Extension `formPost` : les paramètres d'un POST
/// `application/x-www-form-urlencoded` sont ajoutés à la query string, de
/// sorte que l'auth et les handlers ne lisent qu'une seule source (la query).
async fn form_post_to_query(req: Request, next: Next) -> Response {
    let is_form = req.method() == axum::http::Method::POST
        && req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|ct| ct.split(';').next())
            .is_some_and(|mime| {
                mime.trim()
                    .eq_ignore_ascii_case("application/x-www-form-urlencoded")
            });
    if !is_form {
        return next.run(req).await;
    }
    let (mut parts, body) = req.into_parts();
    let Ok(form) = axum::body::to_bytes(body, FORM_POST_MAX_BYTES).await else {
        return Error::BadRequest("corps formPost illisible ou trop volumineux".into())
            .into_response();
    };
    let form = String::from_utf8_lossy(&form);
    let query: Vec<&str> = [parts.uri.query().unwrap_or(""), form.trim()]
        .into_iter()
        .filter(|q| !q.is_empty())
        .collect();
    let uri = format!("{}?{}", parts.uri.path(), query.join("&"));
    match uri.parse() {
        Ok(uri) => parts.uri = uri,
        Err(_) => return Error::BadRequest("paramètres formPost invalides".into()).into_response(),
    }
    next.run(Request::from_parts(parts, Body::empty())).await
}

/// Middleware d'authentification de la facade : résout l'utilisateur Hub via
/// `IdentityManager::authenticate` (apiKey ou token legacy `u`/`s`/`t`) et
/// l'insère dans les extensions de la requête. Sans credentials valides →
/// 401, code Subsonic 40. Le `u` seul ne suffit jamais.
async fn require_auth(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let params = parse_query(req.uri().query().unwrap_or(""));
    match state.identity.authenticate(&params) {
        Some(user) => {
            req.extensions_mut().insert(user);
            next.run(req).await
        }
        None => Error::Unauthorized.into_response(),
    }
}

/// Utilisateur Hub authentifié par le middleware [`require_auth`].
pub struct AuthUser(pub HubUser);

impl<S: Send + Sync> FromRequestParts<S> for AuthUser {
    type Rejection = Error;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self> {
        parts
            .extensions
            .get::<HubUser>()
            .cloned()
            .map(AuthUser)
            .ok_or(Error::Unauthorized)
    }
}

/// Parse une query string (`a=1&b=hello%20world`) en map, avec décodage
/// percent-encoding et `+` → espace.
fn parse_query(query: &str) -> HashMap<String, String> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let decoded = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|hex| u8::from_str_radix(hex, 16).ok());
                match decoded {
                    Some(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn ping(State(_state): State<AppState>) -> Json<Value> {
    Json(subsonic::ok(json!({
        "serverVersion": env!("CARGO_PKG_VERSION"),
        "openSubsonic": true
    })))
}

/// `getLicense` : pseudo-endpoint système servi **localement** par le Hub
/// (issue #13 / D1) — le Hub n'a pas de licence à vérifier : toujours valide.
/// Un client Subsonic standard (Symfonium, Feishin…) appelle `ping` puis
/// `getLicense` à la connexion : les deux répondent `ok` sans contacter
/// aucun membre.
async fn get_license() -> Json<Value> {
    Json(subsonic::ok(json!({
        "license": { "valid": true }
    })))
}

/// Route `/rest/*` inconnue : réponse Subsonic JSON propre
/// (`status:"failed"`, code 0, HTTP 501) — jamais le 404 HTML d'axum,
/// que les clients Subsonic ne savent pas parser ("réplique incomprise").
async fn rest_unknown() -> Response {
    Error::NotImplemented("endpoint non exposé par la facade du Hub (v1)").into_response()
}

/// Capacités agrégées des membres sains. Si aucun membre n'annonce
/// d'extension (Subsonic pur), la liste est vide : la facade se comporte
/// comme un serveur Subsonic noyau 1.13+ (dégradation propre, invariant §4).
async fn open_subsonic_extensions(State(state): State<AppState>) -> Json<Value> {
    let extensions = state.registry.capabilities().await;
    Json(subsonic::ok(
        json!({ "openSubsonicExtensions": extensions }),
    ))
}

/// `getArtists` : servi depuis l'index global (issue #14 / D2, ADR 0003
/// option 1) — artistes du cluster dédoublonnés par groupe de
/// réconciliation, IDs composés. Aucun membre n'est contacté.
async fn get_artists(
    State(state): State<AppState>,
    Query(_params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let artists = state.query.list_artists().await?;
    Ok(Json(subsonic::ok(from_index::artists_payload(&artists))))
}

/// `getArtist?id=<id composé>` : servi depuis l'index — l'artiste +
/// **tous ses albums sur tout le cluster** (issue #14 / D2).
/// 404/code 70 si l'id est inconnu de l'index.
async fn get_artist(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let id = requested_id(&params)?;
    match state.query.artist_albums(&id).await? {
        Some((artist, albums)) => {
            let mut a = from_index::artist_json(&artist, Some(albums.len() as i64));
            a["album"] =
                serde_json::Value::Array(albums.iter().map(from_index::album_json).collect());
            Ok(Json(subsonic::ok(json!({ "artist": a }))))
        }
        None => Err(Error::DataNotFound(format!(
            "artiste inconnu de l'index : {id}"
        ))),
    }
}

/// `getAlbumList` / `getAlbumList2` : servis depuis l'index global
/// (issue #14 / D2) — albums du cluster dédoublonnés, IDs composés.
/// `type=alphabeticalByName` trie par nom ; les autres critères sont
/// ramenés au tri `(artiste, nom)` en v1. Pagination `size`/`offset`.
async fn get_album_list(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
    OriginalUri(uri): OriginalUri,
) -> Result<Json<Value>> {
    // Le nom de l'endpoint vient de l'URI : la réponse garde la clé du endpoint
    // appelé (`albumList` ou `albumList2`).
    let endpoint = uri
        .path()
        .trim_start_matches("/rest/")
        .trim_end_matches(".view");
    let key = if endpoint.ends_with('2') {
        "albumList2"
    } else {
        "albumList"
    };
    let mut albums = state.query.list_albums().await?;
    if params.get("type").map(String::as_str) == Some("alphabeticalByName") {
        albums.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| {
                    a.composed_id()
                        .to_string()
                        .cmp(&b.composed_id().to_string())
                })
        });
    }
    // Pagination size/offset (comme getAlbumList2 côté membre).
    let offset = params
        .get("offset")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(albums.len());
    let end = match params.get("size").and_then(|v| v.parse::<usize>().ok()) {
        Some(size) => (offset + size).min(albums.len()),
        None => albums.len(),
    };
    let page: Vec<Value> = albums[offset..end]
        .iter()
        .map(from_index::album_json)
        .collect();
    Ok(Json(subsonic::ok(json!({ key: { "album": page } }))))
}

/// `getAlbum?id=<id composé>` : servi depuis l'index — l'album +
/// **tous ses morceaux sur tout le cluster**, dédoublonnés (issue #14 / D2).
/// 404/code 70 si l'id est inconnu de l'index.
async fn get_album(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let id = requested_id(&params)?;
    match state.query.album_songs(&id).await? {
        Some((album, songs)) => {
            let mut a = from_index::album_json(&album);
            a["songCount"] = json!(songs.len());
            a["song"] = serde_json::Value::Array(songs.iter().map(from_index::song_json).collect());
            Ok(Json(subsonic::ok(json!({ "album": a }))))
        }
        None => Err(Error::DataNotFound(format!(
            "album inconnu de l'index : {id}"
        ))),
    }
}

/// `search3` : servi depuis l'index global (issue #15 / D3, ADR 0003 option
/// 1). Artistes, albums et morceaux sont cherchés dans l'index, dédoublonnés
/// par groupe de réconciliation (MBID puis heuristique), avec provenance
/// visible (IDs composés) et les limites `artistCount`/`albumCount`/`songCount`
/// (défaut 20, spec). Aucun membre n'est contacté : la latence est celle de
/// l'index.
async fn search3(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let query = params.get("query").cloned().unwrap_or_default();
    let count = |key: &str| {
        params
            .get(key)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(20)
    };
    let res = state
        .query
        .search3(
            &query,
            count("artistCount"),
            count("albumCount"),
            count("songCount"),
        )
        .await?;
    Ok(Json(subsonic::ok(json!({
        "searchResult3": {
            "artist": res.artists.iter().map(|e| from_index::artist_json(e, None)).collect::<Vec<_>>(),
            "album": res.albums.iter().map(from_index::album_json).collect::<Vec<_>>(),
            "song": res.songs.iter().map(from_index::song_json).collect::<Vec<_>>(),
        }
    }))))
}

async fn stream(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response> {
    let id = params
        .get("id")
        .cloned()
        .ok_or_else(|| Error::BadRequest("paramètre 'id' requis".into()))?;
    stream_id(state, auth.0, &id, &headers).await
}

async fn stream_by_id(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Query(_params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response> {
    stream_id(state, auth.0, &id, &headers).await
}

async fn stream_id(
    state: AppState,
    user: HubUser,
    id: &str,
    headers: &HeaderMap,
) -> Result<Response> {
    let composed = id
        .parse::<ComposedId>()
        .map_err(|e| Error::BadRequest(format!("id invalide '{id}': {e}")))?;
    // L'utilisateur Hub est l'utilisateur **authentifié** par le middleware
    // (jamais le `u` brut de la requête).
    match state.stream.resolve(&composed, &user).await? {
        StreamDecision::RedirectSigned { url } => Ok(Redirect::temporary(&url).into_response()),
        StreamDecision::Relay => {
            let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
            let upstream = state.stream.relay(&composed, range).await?;
            Ok(into_axum_response(upstream))
        }
    }
}

/// `getCoverArt?id=<id composé>` : routé via le **routeur de flux** vers le
/// membre retenu (issue #16 / D4) — 302 signée si le membre retenu est
/// `direct`, relais via le Hub sinon. Le membre retenu est l'occurrence
/// représentative du groupe de réconciliation (index) ; si l'id est inconnu
/// de l'index (pas encore scanné), repli sur le membre propriétaire.
async fn cover_art(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response> {
    let id = params
        .get("id")
        .cloned()
        .ok_or_else(|| Error::BadRequest("paramètre 'id' requis".into()))?;
    cover_art_id(state, auth, &id, &params).await
}

async fn cover_art_by_id(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response> {
    cover_art_id(state, auth, &id, &params).await
}

async fn cover_art_id(
    state: AppState,
    auth: AuthUser,
    id: &str,
    params: &HashMap<String, String>,
) -> Result<Response> {
    let composed = id
        .parse::<ComposedId>()
        .map_err(|e| Error::BadRequest(format!("id invalide '{id}': {e}")))?;
    let size = params.get("size").and_then(|v| v.parse::<u32>().ok());
    // Membre retenu : occurrence représentative du groupe (index) ; repli sur
    // le membre propriétaire si l'id est hors index ou si tous les membres
    // du groupe sont down (owner_member → 503 propre dans ce cas).
    let target = match state.query.occurrences_of(&composed).await {
        Ok(occ) => match state.query.pick_source(occ).await {
            Some(rep) => rep.composed_id(),
            None => {
                proxy::owner_member(&state, &composed).await?;
                composed.clone()
            }
        },
        Err(_) => {
            proxy::owner_member(&state, &composed).await?;
            composed.clone()
        }
    };
    match state
        .stream
        .resolve_cover_art(&target, &auth.0, size)
        .await?
    {
        StreamDecision::RedirectSigned { url } => Ok(Redirect::temporary(&url).into_response()),
        StreamDecision::Relay => {
            let upstream = state.stream.relay_cover_art(&target, size).await?;
            Ok(into_axum_response(upstream))
        }
    }
}

/// `getLyrics?artist=&title=` : endpoint **Subsonic historique** (noyau
/// 1.13+, aucune extension OpenSubsonic requise — spec OpenSubsonic, issue
/// #71 / D10). Acheminé au premier membre sain qui répond `ok` ; un membre
/// en erreur (500/timeout) est sauté (tolérance aux pannes, issue #49 / D6,
/// invariant §4). `artist`/`title` sont forwardés tels quels.
async fn get_lyrics(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let members = state.registry.available_members().await;
    if members.is_empty() {
        return Err(Error::NoHealthyMember);
    }
    let forward = proxy::forward_params(&params);
    let (_target, payload) = fanout_first_ok(&members, "getLyrics.view", &forward).await?;
    Ok(Json(subsonic::ok(payload)))
}

/// `getLyricsBySongId?id=<id composé>` : extension OpenSubsonic
/// **`songLyrics`** (issue #71 / D10) — servie **seulement si un membre sain
/// du cluster l'annonce** (invariant §4 : sinon réponse « non supporté »
/// propre, 501/code 0, et aucun appel hors capacité n'est tenté). L'id
/// composé est routé vers le membre propriétaire s'il annonce
/// `songLyrics`, sinon au premier membre sain qui l'annonce ; un membre en
/// erreur est sauté (issue #49 / D6).
async fn get_lyrics_by_song_id(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let caps = state.registry.capabilities().await;
    if !caps.iter().any(|c| c.name == "songLyrics") {
        return Err(Error::NotImplemented(
            "getLyricsBySongId : aucun membre du cluster n'annonce l'extension OpenSubsonic 'songLyrics'",
        ));
    }
    let id = requested_id(&params)?;
    let members = state.registry.available_members().await;
    // Candidats ordonnés : le membre propriétaire de l'id d'abord, puis les
    // autres membres sains couvrant `songLyrics`.
    let mut candidates: Vec<Member> = members
        .iter()
        .filter(|m| m.supports("songLyrics"))
        .cloned()
        .collect();
    candidates.sort_by_key(|m| m.id != id.member);
    if candidates.is_empty() {
        return Err(Error::NoHealthyMember);
    }
    let mut forward = proxy::forward_params(&params);
    forward.retain(|(k, _)| k != "id");
    forward.push(("id".to_string(), id.local.0));
    let (_target, payload) =
        fanout_first_ok(&candidates, "getLyricsBySongId.view", &forward).await?;
    Ok(Json(subsonic::ok(payload)))
}

/// Appelle `path` sur chaque candidat jusqu'à ce que l'un réponde `ok` ;
/// la réponse retenue a ses IDs recomposés avec l'id de ce membre. Un
/// membre en erreur (500/timeout) est sauté : il ne fait pas tomber la
/// requête (issue #49 / D6, invariant §4).
async fn fanout_first_ok(
    candidates: &[Member],
    path: &str,
    forward: &[(String, String)],
) -> Result<(Member, Value)> {
    let mut last_err = None;
    for target in candidates {
        match target.client().call_raw(path, forward).await {
            Ok(mut payload) => {
                proxy::rewrite_ids(&mut payload, &target.id);
                return Ok((target.clone(), payload));
            }
            Err(e) => {
                tracing::warn!(member = %target.id, error = %e, "appel membre en échec, repli sur le suivant");
                last_err = Some(e);
            }
        }
    }
    Err(Error::Client(last_err.expect("candidats non vide")))
}

/// Endpoint de fédération (issue #8, B4) : un membre déclare qu'un scan a
/// eu lieu via `POST /notify?member=<id>&token=<token>`.
///
/// - **Authentifié** : `member` doit être déclaré dans le manifeste et
///   `token` correspondre au token `/notify` du membre (résolu depuis l'env,
///   comparaison en temps constant) — sinon 401 (code Subsonic 40). Le
///   middleware `require_auth` ne couvrant que `/rest/*`, cette route a sa
///   propre vérification.
/// - **Idempotent** : chaque appel valide programme le même ré-index ciblé
///   du membre notifié, sans effet sur les autres membres ; la réponse est
///   identique à chaque appel.
async fn notify(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let member = params
        .get("member")
        .cloned()
        .ok_or_else(|| Error::BadRequest("paramètre 'member' requis".into()))?;
    let token = params
        .get("token")
        .cloned()
        .ok_or_else(|| Error::BadRequest("paramètre 'token' requis".into()))?;
    if !state.registry.verify_notify(&member, &token) {
        return Err(Error::Unauthorized);
    }
    tracing::info!(member = %member, "notify reçu : ré-index ciblé demandé");
    state.rescan_member(&MemberId(member.clone()));
    Ok(Json(subsonic::ok(
        json!({ "notified": member, "rescan": "scheduled" }),
    )))
}

/// Paramètre `id` de la requête, parsé en ID composé.
fn requested_id(params: &HashMap<String, String>) -> Result<ComposedId> {
    let id = params
        .get("id")
        .ok_or_else(|| Error::BadRequest("paramètre 'id' requis".into()))?;
    id.parse::<ComposedId>()
        .map_err(|e| Error::BadRequest(format!("id invalide '{id}': {e}")))
}

/// Convertit une réponse `reqwest` (flux amont) en réponse axum streamée.
fn into_axum_response(upstream: reqwest::Response) -> Response {
    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    for (name, value) in upstream.headers() {
        builder = builder.header(name, value);
    }
    builder
        .body(Body::from_stream(upstream.bytes_stream()))
        .expect("réponse axum construite")
}
