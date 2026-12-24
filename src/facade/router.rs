//! Routes de la facade OpenSubsonic (`/rest/*`) + endpoint de fédération `/notify`.
//!
//! v1 (profondeur 1) : les endpoints noyau sont acheminés vers les membres
//! sains (proxy + réécriture des IDs en IDs composés, cf. [`super::proxy`]) ;
//! `stream`/`download`/`getCoverArt` passent par le routeur de flux (relais via le Hub en v1, issue #58).
//!
//! **Authentification** (issue #35) : les routes `/rest/*` exigent un client
//! authentifié (apiKey, token legacy `u`/`s`/`t` ou `u`/`p`, vérifié par
//! [`crate::identity::IdentityManager`]) — middleware [`require_auth`]. Seule
//! exception, imposée par la spec : `getOpenSubsonicExtensions`.

use std::collections::HashMap;

use axum::body::Body;
use axum::extract::{FromRequestParts, OriginalUri, Path, Query, Request, State};
use axum::handler::Handler;
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post, MethodRouter};
use axum::Router;
use rand_core::RngCore;
use serde_json::{json, Value};

use crate::app::AppState;
use crate::client::models::{AlbumListType, OpenSubsonicExtension};
use crate::config::SharedList;
use crate::domain::{ComposedId, LocalId, MemberId};
use crate::error::{Error, FailedRequest, Result};
use crate::identity::HubUser;
use crate::index::model::{EntryKind, IndexEntry, ScanStatus};
use crate::query::engine::SearchResults;
use crate::registry::member::Member;
use crate::stream::cover_cache::Cover;

use super::admin;
use super::from_index;
use super::home::{self, HomeEndpoint, NoHome, Params};
use super::numeric_ids;
use super::proxy;
use super::shared;
use super::subsonic;
use super::xml;

pub fn router(state: AppState) -> Router {
    // Les routes `/rest/*` passent par le middleware d'authentification (issue
    // #35) : aucun endpoint de la facade n'est servi sans credentials valides,
    // sauf `getOpenSubsonicExtensions`. `/notify` (fédération, issue #8) est
    // hors de ce périmètre mais a sa propre auth (token du manifeste).
    let api = home_routes(Router::new())
        .route("/rest/ping", rest(ping))
        .route("/rest/ping.view", rest(ping))
        .route("/rest/getLicense", rest(get_license))
        .route("/rest/getLicense.view", rest(get_license))
        // Navigation par dossiers et recherche historique (clients sans ID3).
        .route("/rest/getIndexes", rest(get_indexes))
        .route("/rest/getIndexes.view", rest(get_indexes))
        .route("/rest/getMusicDirectory", rest(get_music_directory))
        .route("/rest/getMusicDirectory.view", rest(get_music_directory))
        .route("/rest/search2", rest(search2))
        .route("/rest/search2.view", rest(search2))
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
        .route("/rest/getSong", rest(get_song))
        .route("/rest/getSong.view", rest(get_song))
        .route("/rest/search3", rest(search3))
        .route("/rest/search3.view", rest(search3))
        .route("/rest/stream", rest(stream))
        .route("/rest/stream.view", rest(stream))
        .route("/rest/stream/{id}", rest(stream_by_id))
        .route("/rest/stream.view/{id}", rest(stream_by_id))
        // `download` : le fichier d'origine (les clients appellent `download.view`).
        .route("/rest/download", rest(download))
        .route("/rest/download/{id}", rest(download_by_id))
        .route("/rest/download.view", rest(download))
        .route("/rest/download.view/{id}", rest(download_by_id))
        // Vidéos : lues en direct chez les membres (non indexées) ; le flux
        // passe par `stream`. `hls` n'est pas servi : sa liste de lecture
        // porterait le credential du compte de service.
        .route("/rest/getVideos", rest(get_videos))
        .route("/rest/getVideos.view", rest(get_videos))
        .route("/rest/getVideoInfo", rest(get_video_info))
        .route("/rest/getVideoInfo.view", rest(get_video_info))
        .route("/rest/getCaptions", rest(get_captions))
        .route("/rest/getCaptions.view", rest(get_captions))
        // Onglet « Titres » d'Ultrasonic : getRandomSongs depuis l'index.
        .route("/rest/getRandomSongs", rest(get_random_songs))
        .route("/rest/getRandomSongs.view", rest(get_random_songs))
        // Servis localement par le Hub (pas de fédération de dossiers ni de
        // genre en v1) : réponses propres, pas d'erreur 501.
        .route("/rest/getMusicFolders", rest(get_music_folders))
        .route("/rest/getMusicFolders.view", rest(get_music_folders))
        .route("/rest/getUser", rest(get_user))
        .route("/rest/getUser.view", rest(get_user))
        .route("/rest/getScanStatus", rest(get_scan_status))
        .route("/rest/getScanStatus.view", rest(get_scan_status))
        .route("/rest/getGenres", rest(get_genres))
        .route("/rest/getGenres.view", rest(get_genres))
        // Appelé par les clients à la lecture : acquitté localement en v1.
        // Playlists : lecture sur tout le cluster.
        .route("/rest/getPlaylists", rest(get_playlists))
        .route("/rest/getPlaylists.view", rest(get_playlists))
        .route("/rest/getPlaylist", rest(get_playlist))
        .route("/rest/getPlaylist.view", rest(get_playlist))
        .route("/rest/scrobble", rest(scrobble))
        .route("/rest/scrobble.view", rest(scrobble))
        .route("/rest/getCoverArt", rest(cover_art))
        .route("/rest/getCoverArt.view", rest(cover_art))
        .route("/rest/getCoverArt/{id}", rest(cover_art_by_id))
        .route("/rest/getLyrics", rest(get_lyrics))
        .route("/rest/getLyrics.view", rest(get_lyrics))
        .route("/rest/getLyricsBySongId", rest(get_lyrics_by_song_id))
        .route("/rest/getLyricsBySongId.view", rest(get_lyrics_by_song_id))
        // Noyau Subsonic 1.13+ acheminés vers les membres sains (comme
        // `getLyrics`, issue #71 / D10) : page artiste des clients
        // (getArtistInfo2 / getTopSongs étaient refusés 501 en v1).
        .route("/rest/getArtistInfo2", rest(get_artist_info2))
        .route("/rest/getArtistInfo2.view", rest(get_artist_info2))
        .route("/rest/getTopSongs", rest(get_top_songs))
        .route("/rest/getTopSongs.view", rest(get_top_songs))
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
        // Seul endpoint public, exigé par la spec OpenSubsonic : déclaré après
        // `route_layer`, il échappe à require_auth.
        .route(
            "/rest/getOpenSubsonicExtensions",
            rest(open_subsonic_extensions),
        )
        .route(
            "/rest/getOpenSubsonicExtensions.view",
            rest(open_subsonic_extensions),
        )
        // Ids numériques (ADR 0007) : au plus près des handlers, sur le JSON.
        .layer(middleware::from_fn_with_state(
            state.clone(),
            numeric_ids::numeric_ids,
        ))
        // XML par défaut : à l'intérieur de formPost, pour voir `f` passé
        // dans le corps, et autour de require_auth, pour traduire ses refus.
        .layer(middleware::from_fn(xml::negotiate_format))
        // formPost : appliqué après (donc autour de) require_auth, pour que
        // les credentials passés dans le corps soient vus par l'auth.
        .layer(middleware::from_fn(form_post_to_query))
        .layer(middleware::from_fn(trace_requests))
        .layer(middleware::from_fn(log_refusals));
    Router::new()
        .merge(api)
        .route("/notify", post(notify))
        .merge(admin::routes().layer(middleware::from_fn(trace_requests)))
        .with_state(state)
}

/// **Métrique facade** (issue #22 / F1) : chaque requête est tracée avec sa
/// latence et son statut HTTP — champ `metric = "facade.request"`. Jamais la
/// query string, qui porte les credentials du client.
async fn trace_requests(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let start = std::time::Instant::now();
    let resp = next.run(req).await;
    // NB mono-ligne (sigil `%`) : un macro multi-ligne génère des lignes
    // d'arguments à compteur nul en lcov, comptées non couvertes par SonarCloud.
    tracing::info!(metric = "facade.request", method = %method, path, status = resp.status().as_u16(), latency_ms = start.elapsed().as_millis() as u64, "requête facade");
    resp
}

/// Trace chaque requête `/rest/*` refusée (authentification, paramètre,
/// écriture interdite, route inconnue…) : chemin, statut HTTP, code et
/// message Subsonic. Jamais la query, qui porte les credentials.
async fn log_refusals(req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let resp = next.run(req).await;
    if let Some(f) = resp.extensions().get::<FailedRequest>() {
        tracing::info!(
            path,
            status = resp.status().as_u16(),
            code = f.code,
            detail = %f.detail,
            "requête refusée"
        );
    }
    resp
}

/// Route `/rest/*` : GET, ou POST pour l'extension OpenSubsonic `formPost`
/// (toujours annoncée par la facade, qui la sert elle-même).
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

async fn ping() -> Json<Value> {
    Json(subsonic::ok(json!({})))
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

/// Extensions servies par le Hub lui-même, quels que soient les membres.
const HUB_EXTENSIONS: [&str; 2] = ["apiKeyAuthentication", "formPost"];

/// Extensions que la facade relaie : annoncées seulement si un membre sain les
/// couvre (`transcodeOffset` : `timeOffset` transmis par `stream`).
const RELAYED_EXTENSIONS: [&str; 2] = ["songLyrics", "transcodeOffset"];

/// Extensions réellement servies par la facade. Une extension de membre que la
/// facade ne relaie pas (`transcoding`…) n'est pas annoncée (invariant §4).
async fn open_subsonic_extensions(State(state): State<AppState>) -> Json<Value> {
    let relayed = state.registry.capabilities().await.into_iter();
    let extensions: Vec<OpenSubsonicExtension> = HUB_EXTENSIONS
        .map(|name| OpenSubsonicExtension {
            name: name.into(),
            versions: vec![1],
        })
        .into_iter()
        .chain(relayed.filter(|e| RELAYED_EXTENSIONS.contains(&e.name.as_str())))
        .collect();
    Json(subsonic::ok(
        json!({ "openSubsonicExtensions": extensions }),
    ))
}

/// `getArtists` : servi depuis l'index global (issue #14 / D2, ADR 0003
/// option 1) — artistes du cluster dédoublonnés par groupe de
/// réconciliation, IDs composés, `albumCount` renseigné (dédoublonné comme
/// `getArtist`, sinon les clients affichent « 0 albums » dans la liste).
/// Aucun membre n'est contacté.
async fn get_artists(
    State(state): State<AppState>,
    Query(_params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let artists = state.query.list_artists().await?;
    let counts = state.query.album_counts(&artists).await?;
    Ok(Json(subsonic::ok(from_index::artists_payload(
        &artists, &counts,
    ))))
}

/// `getIndexes` : mêmes artistes que `getArtists`, vus comme des dossiers
/// (clients sans ID3). `lastModified` = maintenant : le client ne met jamais
/// en cache une liste périmée.
async fn get_indexes(State(state): State<AppState>) -> Result<Json<Value>> {
    let artists = state.query.list_artists().await?;
    let counts = state.query.album_counts(&artists).await?;
    let mut indexes = from_index::artists_payload(&artists, &counts)["artists"].take();
    for group in indexes["index"].as_array_mut().into_iter().flatten() {
        for artist in group["artist"].as_array_mut().into_iter().flatten() {
            from_index::as_artist_directory(artist);
        }
    }
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    indexes["lastModified"] = json!(now.as_millis() as u64);
    Ok(Json(subsonic::ok(json!({ "indexes": indexes }))))
}

/// `getMusicDirectory?id=` : dossier d'un artiste (ses albums) ou d'un album
/// (ses morceaux), depuis l'index. Les ids de dossier artiste sont préfixés :
/// un membre Subsonic peut donner le même id à un artiste et à un album.
async fn get_music_directory(
    State(state): State<AppState>,
    Query(mut params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let artist_dir = params
        .get("id")
        .and_then(|id| id.strip_prefix(from_index::ARTIST_DIR))
        .map(str::to_string);
    let is_artist = artist_dir.is_some();
    if let Some(id) = artist_dir {
        params.insert("id".into(), id);
    }
    let id = requested_id(&params)?;
    let unknown = || Error::DataNotFound(format!("dossier inconnu de l'index : {id}"));
    let (entry, children) = if is_artist {
        let (artist, albums) = state.query.artist_albums(&id).await?.ok_or_else(unknown)?;
        (artist, album_directories(&state, &albums).await?)
    } else {
        let (album, songs) = state.query.album_songs(&id).await?.ok_or_else(unknown)?;
        (album, songs.iter().map(from_index::song_json).collect())
    };
    let mut directory = json!({ "id": id.to_string(), "name": entry.title, "child": children });
    if is_artist {
        from_index::as_artist_directory(&mut directory);
    }
    Ok(Json(subsonic::ok(json!({ "directory": directory }))))
}

/// Albums vus comme des sous-dossiers, avec leur nombre de morceaux.
async fn album_directories(state: &AppState, albums: &[IndexEntry]) -> Result<Vec<Value>> {
    let counts = state.query.track_counts(albums).await?;
    Ok(albums
        .iter()
        .map(|a| {
            from_index::album_directory_json(
                a,
                counts.get(&(a.member.clone(), a.local_id.clone())).copied(),
            )
        })
        .collect())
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
            let counts = state.query.track_counts(&albums).await?;
            let song_count =
                |a: &IndexEntry| counts.get(&(a.member.clone(), a.local_id.clone())).copied();
            let mut a = from_index::artist_json(&artist, Some(albums.len() as i64));
            a["album"] = serde_json::Value::Array(
                albums
                    .iter()
                    .map(|al| from_index::album_json(al, song_count(al)))
                    .collect(),
            );
            Ok(Json(subsonic::ok(json!({ "artist": a }))))
        }
        None => Err(Error::DataNotFound(format!(
            "artiste inconnu de l'index : {id}"
        ))),
    }
}

/// `getAlbumList` / `getAlbumList2` : `recent`, `frequent`, `highest` et
/// `starred` viennent de la bibliothèque de rattachement, sauf les listes
/// communes ([`super::shared`], ADR 0008) ; les autres sont servis depuis
/// l'index, ordonnés selon `type` (voir [`crate::query::engine::QueryEngine::album_list`]), paginé
/// par `size` (défaut 10, max 500, spec) et `offset`. `type` absent ou
/// inconnu → erreur code 10 (paramètre requis par la spec).
async fn get_album_list(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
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
    let raw_type = params.get("type").map(String::as_str).unwrap_or_default();
    let list_type = AlbumListType::parse(raw_type)
        .ok_or_else(|| Error::BadRequest(format!("paramètre 'type' invalide : '{raw_type}'")))?;
    // Le type n'est pas un secret : tracé pour situer les listes lentes.
    tracing::info!(
        metric = "facade.album_list",
        list = list_type.as_str(),
        "liste d'albums demandée"
    );
    let shared = SharedList::of(list_type).filter(|l| state.config.shared_lists.contains(l));
    // Écoutes, notes et favoris non communs : état utilisateur, servi par la
    // bibliothèque de rattachement (ADR 0005).
    let personal = matches!(
        list_type,
        AlbumListType::Recent
            | AlbumListType::Frequent
            | AlbumListType::Highest
            | AlbumListType::Starred
    );
    if personal && shared.is_none() {
        let spec = if key == "albumList2" {
            HomeEndpoint {
                endpoint: "getAlbumList2",
                id_keys: &[],
                no_home: NoHome::Empty(|| json!({ "albumList2": { "album": [] } })),
            }
        } else {
            HomeEndpoint {
                endpoint: "getAlbumList",
                id_keys: &[],
                no_home: NoHome::Empty(|| json!({ "albumList": { "album": [] } })),
            }
        };
        let payload = home::forward(&state, &user, params.into_iter().collect(), spec).await?;
        return Ok(Json(subsonic::ok(payload)));
    }
    let int = |k: &str| params.get(k).and_then(|v| v.parse::<i64>().ok());
    let size = params
        .get("size")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(10)
        .min(500);
    let offset = params
        .get("offset")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let albums = match shared {
        Some(list) => shared::album_list(&state, list, offset, size).await?,
        None => {
            let (from, to) = (int("fromYear"), int("toYear"));
            state
                .query
                .album_list(list_type, from, to, random_seed(), offset, size)
                .await?
        }
    };
    // `getAlbumList2` (ID3) n'a pas les champs de dossier.
    let page = if key == "albumList2" {
        let counts = state.query.track_counts(&albums).await?;
        albums
            .iter()
            .map(|a| {
                from_index::album_json(
                    a,
                    counts.get(&(a.member.clone(), a.local_id.clone())).copied(),
                )
            })
            .collect()
    } else {
        album_directories(&state, &albums).await?
    };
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
            let mut a = from_index::album_json(&album, Some(songs.len() as i64));
            a["song"] = serde_json::Value::Array(songs.iter().map(from_index::song_json).collect());
            Ok(Json(subsonic::ok(json!({ "album": a }))))
        }
        None => Err(Error::DataNotFound(format!(
            "album inconnu de l'index : {id}"
        ))),
    }
}

/// `getSong?id=<id composé>` : le morceau **demandé**, depuis l'index — pas
/// l'occurrence représentative de son groupe. 404/code 70 si l'id est inconnu
/// ou ne désigne pas un morceau.
async fn get_song(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let id = requested_id(&params)?;
    let occurrences = state.query.resolve(&id).await?;
    let song = occurrences
        .iter()
        .find(|e| e.kind == EntryKind::Track)
        .ok_or_else(|| Error::DataNotFound(format!("morceau inconnu de l'index : {id}")))?;
    Ok(Json(subsonic::ok(
        json!({ "song": from_index::song_json(song) }),
    )))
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
    let res = search_index(&state, &params).await?;
    let counts = state.query.track_counts(&res.albums).await?;
    let artist_counts = state.query.album_counts(&res.artists).await?;
    Ok(Json(subsonic::ok(json!({
        "searchResult3": {
            "artist": res.artists.iter().map(|e| from_index::artist_json(e, artist_counts.get(&(e.member.clone(), e.local_id.clone())).copied())).collect::<Vec<_>>(),
            "album": res.albums.iter().map(|a| from_index::album_json(a, counts.get(&(a.member.clone(), a.local_id.clone())).copied())).collect::<Vec<_>>(),
            "song": res.songs.iter().map(from_index::song_json).collect::<Vec<_>>(),
        }
    }))))
}

/// `search2` : la recherche de `search3`, résultats vus comme des dossiers.
async fn search2(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let res = search_index(&state, &params).await?;
    let artists: Vec<Value> = res
        .artists
        .iter()
        .map(|e| {
            let mut artist = from_index::artist_json(e, None);
            from_index::as_artist_directory(&mut artist);
            artist
        })
        .collect();
    Ok(Json(subsonic::ok(json!({
        "searchResult2": {
            "artist": artists,
            "album": album_directories(&state, &res.albums).await?,
            "song": res.songs.iter().map(from_index::song_json).collect::<Vec<_>>(),
        }
    }))))
}

/// Recherche dans l'index avec les limites et décalages de la requête.
async fn search_index(state: &AppState, params: &HashMap<String, String>) -> Result<SearchResults> {
    // Un `*` final est le joker « commence par » de Subsonic (l'application
    // officielle l'ajoute pendant la frappe) ; la recherche « contient » le
    // couvre déjà.
    let query = params.get("query").map(String::as_str).unwrap_or_default();
    let query = query.trim_end_matches('*');
    let count = |key: &str| {
        params
            .get(key)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(20)
    };
    let offset = |key: &str| {
        params
            .get(key)
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0)
    };
    let pages = [
        (offset("artistOffset"), count("artistCount")),
        (offset("albumOffset"), count("albumCount")),
        (offset("songOffset"), count("songCount")),
    ];
    state.query.search3_page(query, pages).await
}

/// Paramètres de lecture/transcodage de `stream`/`download` (spec Subsonic :
/// `maxBitRate`, `format`, `timeOffset`, `size`, `estimateContentLength`,
/// `converted`) : forwardés tels quels au membre retenu (relais) —
/// la sémantique de la requête est préservée (invariant §6).
const STREAM_FORWARD_PARAMS: [&str; 6] = [
    "maxBitRate",
    "format",
    "timeOffset",
    "size",
    "estimateContentLength",
    "converted",
];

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
    stream_id(state, auth.0, &id, &params, &headers).await
}

async fn stream_by_id(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response> {
    stream_id(state, auth.0, &id, &params, &headers).await
}

async fn download(
    state: State<AppState>,
    auth: AuthUser,
    Query(mut params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response> {
    // Sans `format=raw`, `stream` laisse le membre transcoder.
    params.insert("format".into(), "raw".into());
    params.remove("maxBitRate");
    stream(state, auth, Query(params), headers).await
}

async fn download_by_id(
    state: State<AppState>,
    auth: AuthUser,
    Path(id): Path<String>,
    Query(mut params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response> {
    params.insert("id".into(), id);
    download(state, auth, Query(params), headers).await
}

/// `getVideos` : les vidéos de tous les membres disponibles, à la suite. Un
/// membre en erreur ou sans vidéos (endpoint absent) réduit la liste sans
/// faire tomber la requête (invariant §4).
async fn get_videos(State(state): State<AppState>) -> Result<Json<Value>> {
    let mut videos = Vec::new();
    let mut members = proxy::available_members(&state).await?;
    members.sort_by_key(|a| a.id.to_string());
    for member in members {
        match member.client().call_raw("getVideos.view", &[]).await {
            Ok(mut payload) => {
                proxy::rewrite_ids(&mut payload, &member.id);
                if let Some(Value::Array(found)) = payload.pointer_mut("/videos/video") {
                    videos.append(found);
                }
            }
            Err(e) => tracing::warn!(member = %member.id, error = %e, "vidéos non listées"),
        }
    }
    Ok(Json(subsonic::ok(json!({ "videos": { "video": videos } }))))
}

/// `getVideoInfo` : servi par le membre propriétaire de l'id.
async fn get_video_info(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let id = requested_id(&params)?;
    let member = proxy::owner_member(&state, &id).await?;
    let mut payload = member
        .client()
        .call_raw("getVideoInfo.view", &[("id".into(), id.local.0)])
        .await?;
    proxy::rewrite_ids(&mut payload, &member.id);
    Ok(Json(subsonic::ok(payload)))
}

/// `getCaptions` : sous-titres relayés depuis le membre propriétaire.
async fn get_captions(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response> {
    let id = requested_id(&params)?;
    let member = proxy::owner_member(&state, &id).await?;
    let mut extra = vec![("id", id.local.0)];
    if let Some(format) = params.get("format") {
        extra.push(("format", format.clone()));
    }
    let upstream = member
        .client()
        .fetch_binary("getCaptions.view", &extra, None)
        .await?;
    Ok(into_axum_response(upstream))
}

async fn stream_id(
    state: AppState,
    user: HubUser,
    id: &str,
    params: &HashMap<String, String>,
    headers: &HeaderMap,
) -> Result<Response> {
    let composed = id
        .parse::<ComposedId>()
        .map_err(|e| Error::BadRequest(format!("id invalide '{id}': {e}")))?;
    let extra: Vec<(String, String)> = STREAM_FORWARD_PARAMS
        .iter()
        .filter_map(|k| params.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect();
    // Membre retenu : occurrence représentative du groupe (index) — si
    // l'instance source est down et qu'un doublon existe ailleurs, le flux
    // bascule sur l'alternative (issue #21 / E4) ; repli sur le membre
    // propriétaire si l'id est hors index ou tous les membres sont down.
    // La sémantique de la requête (contenu, utilisateur, paramètres de
    // lecture) est inchangée quel que soit le membre retenu (invariant §6).
    let target = pick_target(&state, &composed, EntryKind::Track).await;
    // v1 : **relais uniquement** (issue #58 / SEC-N5) — aucune 302 signée
    // n'est émise tant qu'aucun membre ne vérifie le jeton HMAC côté membre :
    // une URL de redirection embarquerait le credential du compte de service.
    // L'utilisateur Hub est l'utilisateur **authentifié** par le middleware
    // (jamais le `u` brut de la requête) — non transmis au membre (le relais
    // s'authentifie avec le compte de service).
    let _ = user;
    let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
    let upstream = state.stream.relay(&target, range, &extra).await?;
    Ok(into_axum_response(upstream))
}

/// `getCoverArt?id=<id composé>` : routé via le **routeur de flux** vers le
/// membre retenu (issue #16 / D4) — relais via le Hub en v1 (issue #58).
/// Le membre retenu est l'occurrence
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
    // du groupe sont down. La disponibilité finale est du ressort du routeur
    // de flux : un membre down n'est pas rejeté ici (503), le relais est tenté.
    let (target, voter) = pick_cover(&state, &composed).await;
    // v1 : relais uniquement (issue #58 / SEC-N5), comme pour le flux.
    // L'utilisateur authentifié (`auth`) n'est pas transmis au membre : le
    // relais s'authentifie avec le compte de service.
    let _ = auth;
    let key = (target.to_string(), size);
    if let Some(cover) = state.covers.get(&key) {
        return Ok(cover_response(cover));
    }
    let started = std::time::Instant::now();
    let upstream = state.stream.relay_cover_art(&target, size).await?;
    let content_type = upstream
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .filter(|t| t.starts_with("image/"))
        .map(str::to_string);
    let Some(content_type) = content_type.filter(|_| upstream.status().is_success()) else {
        return Ok(into_axum_response(upstream));
    };
    let bytes = upstream.bytes().await?;
    // Album sans pochette : le membre sert son image par défaut en 200. Le
    // client doit recevoir un 404 pour afficher son repli (artiste, album).
    if state
        .covers
        .is_placeholder(&key, &target.member.to_string(), voter.as_deref(), &bytes)
    {
        return Err(Error::DataNotFound(format!("pas de pochette pour '{id}'")));
    }
    tracing::info!(metric = "cover.fetch", member = %target.member, bytes = bytes.len(), latency_ms = started.elapsed().as_millis() as u64, "pochette lue chez le membre");
    let cover = Cover {
        content_type,
        bytes,
    };
    state.covers.put(key, cover.clone());
    Ok(cover_response(cover))
}

/// Pochette à relayer pour `requested`, et l'album au nom duquel elle compte
/// dans la détection de l'image par défaut (`None` : un artiste ne compte pas,
/// sa pochette est souvent celle d'un de ses albums). Comme le flux, la
/// pochette vient de l'occurrence représentative du groupe ; hors index, l'id
/// est relayé tel quel.
async fn pick_cover(state: &AppState, requested: &ComposedId) -> (ComposedId, Option<String>) {
    let Ok(Some(entry)) = state.store.find_by_cover_art(requested).await else {
        return (requested.clone(), Some(requested.to_string()));
    };
    let voter = (entry.kind != EntryKind::Artist).then(|| entry.album.to_lowercase());
    let occurrences = state
        .query
        .occurrences_of(&entry.composed_id(), entry.kind)
        .await
        .unwrap_or_default();
    let target = state
        .query
        .pick_source(occurrences)
        .await
        .filter(|rep| rep.member != requested.member)
        .and_then(|rep| {
            // Membre sans `coverArt` des deux côtés : l'id est la seule poignée.
            let cover = rep
                .media
                .cover_art
                .map(LocalId)
                .or_else(|| entry.media.cover_art.is_none().then_some(rep.local_id))?;
            Some(ComposedId::new(rep.member, cover))
        })
        .unwrap_or_else(|| requested.clone());
    (target, voter)
}

fn cover_response(cover: Cover) -> Response {
    (
        [
            (header::CONTENT_TYPE, cover.content_type),
            (header::CACHE_CONTROL, "private, max-age=86400".to_string()),
        ],
        cover.bytes,
    )
        .into_response()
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

/// `getArtistInfo2?id=<id composé>` : endpoint **noyau Subsonic 1.13+**
/// (biographie, artistes similaires — données du membre, non
/// synthétisables par le Hub). Acheminé au **membre propriétaire** de l'id
/// d'abord, puis aux autres membres sains (un membre en erreur est sauté,
/// issue #49 / D6) ; l'id composé est réécrit en id local à l'aller et les
/// ids de la réponse recomposés (invariant §1). Aucune extension requise :
/// un membre Subsonic pur le sert (invariant §4).
async fn get_artist_info2(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let id = requested_id(&params)?;
    let members = state.registry.available_members().await;
    if members.is_empty() {
        return Err(Error::NoHealthyMember);
    }
    // Candidats ordonnés : le membre propriétaire de l'id d'abord.
    let mut candidates = members;
    candidates.sort_by_key(|m| m.id != id.member);
    let mut forward = proxy::forward_params(&params);
    forward.retain(|(k, _)| k != "id");
    forward.push(("id".to_string(), id.local.0));
    let (_target, payload) = fanout_first_ok(&candidates, "getArtistInfo2.view", &forward).await?;
    Ok(Json(subsonic::ok(payload)))
}

/// `getTopSongs?artist=<nom>&count=` : endpoint **noyau Subsonic 1.13+**
/// (paramètre = nom d'artiste, pas un id) : premier membre sain qui répond
/// `ok` ; les ids des morceaux de la réponse sont recomposés (invariant §1).
async fn get_top_songs(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    if !params.contains_key("artist") {
        return Err(Error::BadRequest("paramètre 'artist' requis".into()));
    }
    let members = state.registry.available_members().await;
    if members.is_empty() {
        return Err(Error::NoHealthyMember);
    }
    let forward = proxy::forward_params(&params);
    let (_target, payload) = fanout_first_ok(&members, "getTopSongs.view", &forward).await?;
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

/// Membre retenu pour servir un contenu (flux, pochette) : l'occurrence
/// représentative du groupe de réconciliation (index, politique de source —
/// membres `down` exclus, issue #21 / E4) ; repli sur le **membre
/// propriétaire** de l'id si l'id est hors index ou si tous les membres du
/// groupe sont down. Un autre id du **même membre** ne remplace jamais l'id
/// demandé : ce serait un autre contenu (invariant §6). Un membre down n'est pas rejeté ici : le relais est
/// tenté (la sonde peut être en panne fausse, issue #19 / E2).
async fn pick_target(state: &AppState, composed: &ComposedId, kind: EntryKind) -> ComposedId {
    match state.query.occurrences_of(composed, kind).await {
        Ok(occ) => state
            .query
            .pick_source(occ)
            .await
            .map(|rep| rep.composed_id())
            .filter(|rep| rep.member != composed.member)
            .unwrap_or_else(|| composed.clone()),
        Err(_) => composed.clone(),
    }
}

/// Seed des tirages aléatoires (`random`), depuis `OsRng` ; le moteur prend
/// le seed en paramètre pour rester déterministe en test.
fn random_seed() -> u64 {
    let mut seed = [0u8; 8];
    rand_core::OsRng.fill_bytes(&mut seed);
    u64::from_le_bytes(seed)
}

/// Paramètre `id` de la requête, parsé en ID composé.
fn requested_id(params: &HashMap<String, String>) -> Result<ComposedId> {
    let id = params
        .get("id")
        .ok_or_else(|| Error::BadRequest("paramètre 'id' requis".into()))?;
    id.parse::<ComposedId>()
        .map_err(|e| Error::BadRequest(format!("id invalide '{id}': {e}")))
}

/// Headers hop-by-hop (RFC 9110 §7.6.1) : jamais retransmis d'un relais à
/// l'autre. Copier `transfer-encoding: chunked` d'un membre qui stream en
/// chunked produirait une réponse mal formée côté client (le corps ne serait
/// pas ré-encodé en chunks) → « erreur réseau » côté client.
const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Headers d'une réponse amont à copier telles quelles dans la réponse relayée.
fn forwardable_headers(headers: &HeaderMap) -> Vec<(&header::HeaderName, &header::HeaderValue)> {
    headers
        .iter()
        .filter(|(name, _)| !HOP_BY_HOP.contains(&name.as_str()))
        .collect()
}

/// Convertit une réponse `reqwest` (flux amont) en réponse axum streamée.
fn into_axum_response(upstream: reqwest::Response) -> Response {
    let status =
        StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    for (name, value) in forwardable_headers(upstream.headers()) {
        builder = builder.header(name, value);
    }
    builder
        .body(Body::from_stream(upstream.bytes_stream()))
        .expect("réponse axum construite")
}

/// `getRandomSongs` (noyau Subsonic 1.13+) : c'est **cet endpoint** que
/// l'onglet « Titres » d'Ultrasonic appelle (`getRandomSongs.view?size=N`).
/// Servi depuis l'index global : `size` morceaux au hasard (défaut 10),
/// dédoublonnés par groupe de réconciliation, filtres `fromYear`/`toYear`.
/// `genre`/`musicFolderId` ne sont pas indexés en v1 (dégradation propre).
async fn get_random_songs(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let size = params
        .get("size")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(10)
        .max(1);
    let from_year = params.get("fromYear").and_then(|v| v.parse::<i64>().ok());
    let to_year = params.get("toYear").and_then(|v| v.parse::<i64>().ok());
    let songs = state
        .query
        .random_songs(size, from_year, to_year, random_seed())
        .await?;
    Ok(Json(subsonic::ok(json!({
        "randomSongs": {
            "song": songs.iter().map(from_index::song_json).collect::<Vec<_>>(),
        }
    }))))
}

/// `getMusicFolders` : servi **localement** — le Hub expose un unique
/// dossier racine virtuel (id `0`) nommé d'après le cluster du manifeste.
async fn get_music_folders(State(state): State<AppState>) -> Json<Value> {
    let name = state.registry.signed_manifest().manifest.cluster.clone();
    Json(subsonic::ok(json!({
        "musicFolders": { "musicFolder": [{ "id": "0", "name": name }] }
    })))
}

/// `getUser?username=` : servi **localement** depuis les utilisateurs du
/// Hub. Un utilisateur ne peut lire que son propre compte (pas de rôle
/// admin en v1) : autre `username` → code 50. Rôles : lecture et
/// téléchargement pour tous ; playlists et scrobble seulement avec une
/// bibliothèque de rattachement (ADR 0005 : sans elle, ces écritures sont
/// refusées) ; aucun rôle d'administration ou d'envoi de contenu.
async fn get_user(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let username = params
        .get("username")
        .ok_or_else(|| Error::BadRequest("paramètre 'username' requis".into()))?;
    if *username != user.0 {
        return Err(Error::Forbidden(
            "lecture du compte d'un autre utilisateur".into(),
        ));
    }
    let writes = state.identity.home_of(&user).is_some();
    Ok(Json(subsonic::ok(json!({
        "user": {
            "username": user.0,
            "scrobblingEnabled": writes,
            "adminRole": false,
            "settingsRole": false,
            "downloadRole": true,
            "uploadRole": false,
            "playlistRole": writes,
            "coverArtRole": false,
            "commentRole": false,
            "podcastRole": false,
            "streamRole": true,
            "jukeboxRole": false,
            "shareRole": false,
            "videoConversionRole": false,
            "folder": [0],
        }
    }))))
}

/// `getScanStatus` : état du scan de l'**index du Hub** (et non des
/// membres) — `scanning` tant qu'un scan de membre est en cours, `count` =
/// morceaux indexés.
async fn get_scan_status(State(state): State<AppState>) -> Result<Json<Value>> {
    let scans = state.store.all_scans().await?;
    let scanning = scans.iter().any(|s| s.status == ScanStatus::Running);
    let mut count = 0;
    for m in state.registry.members().await {
        if m.disabled {
            continue;
        }
        count += state.store.count_kind(&m.id, EntryKind::Track).await?;
    }
    Ok(Json(subsonic::ok(json!({
        "scanStatus": { "scanning": scanning, "count": count }
    }))))
}

/// `getGenres` : le genre n'est pas indexé en v1 → liste vide propre.
async fn get_genres() -> Json<Value> {
    Json(subsonic::ok(json!({ "genres": { "genre": [] } })))
}

/// `scrobble` : écoute enregistrée sur la bibliothèque de rattachement
/// (ADR 0005, issue #77) ; contenu hors bibliothèque ignoré.
async fn scrobble(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    let payload = home::scrobble(&state, &user, params).await?;
    Ok(Json(subsonic::ok(payload)))
}

async fn get_playlists(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    let payload = home::playlists(&state, &user, params).await?;
    Ok(Json(subsonic::ok(payload)))
}

async fn get_playlist(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    let payload = home::playlist(&state, &user, params).await?;
    Ok(Json(subsonic::ok(payload)))
}

/// Endpoints servis par la bibliothèque de rattachement (ADR 0005).
const HOME_ENDPOINTS: &[HomeEndpoint] = &[
    // #77 : écoutes en cours.
    HomeEndpoint {
        endpoint: "getNowPlaying",
        id_keys: &[],
        no_home: NoHome::Empty(|| json!({ "nowPlaying": {} })),
    },
    // #78 : favoris et notes.
    HomeEndpoint {
        endpoint: "getStarred",
        id_keys: &[],
        no_home: NoHome::Empty(|| json!({ "starred": {} })),
    },
    HomeEndpoint {
        endpoint: "star",
        id_keys: &["id", "albumId", "artistId"],
        no_home: NoHome::Forbidden,
    },
    HomeEndpoint {
        endpoint: "unstar",
        id_keys: &["id", "albumId", "artistId"],
        no_home: NoHome::Forbidden,
    },
    HomeEndpoint {
        endpoint: "setRating",
        id_keys: &["id"],
        no_home: NoHome::Forbidden,
    },
    HomeEndpoint {
        endpoint: "getStarred2",
        id_keys: &[],
        no_home: NoHome::Empty(|| json!({ "starred2": {} })),
    },
    // #79 : playlists (ids de playlist propres à la bibliothèque).
    HomeEndpoint {
        endpoint: "createPlaylist",
        id_keys: &["playlistId", "songId"],
        no_home: NoHome::Forbidden,
    },
    HomeEndpoint {
        endpoint: "updatePlaylist",
        id_keys: &["playlistId", "songIdToAdd"],
        no_home: NoHome::Forbidden,
    },
    HomeEndpoint {
        endpoint: "deletePlaylist",
        id_keys: &["id"],
        no_home: NoHome::Forbidden,
    },
    // #80 : file de lecture et signets.
    HomeEndpoint {
        endpoint: "savePlayQueue",
        id_keys: &["id", "current"],
        no_home: NoHome::Forbidden,
    },
    HomeEndpoint {
        endpoint: "getPlayQueue",
        id_keys: &[],
        no_home: NoHome::Empty(|| json!({})),
    },
    HomeEndpoint {
        endpoint: "createBookmark",
        id_keys: &["id"],
        no_home: NoHome::Forbidden,
    },
    HomeEndpoint {
        endpoint: "getBookmarks",
        id_keys: &[],
        no_home: NoHome::Empty(|| json!({ "bookmarks": {} })),
    },
    HomeEndpoint {
        endpoint: "deleteBookmark",
        id_keys: &["id"],
        no_home: NoHome::Forbidden,
    },
];

/// Routes `/rest/<endpoint>` et `.view` des [`HOME_ENDPOINTS`].
fn home_routes(mut api: Router<AppState>) -> Router<AppState> {
    for &spec in HOME_ENDPOINTS {
        let handler = move |State(state): State<AppState>,
                            AuthUser(user): AuthUser,
                            Query(params): Query<Params>| async move {
            let payload = home::forward(&state, &user, params, spec).await?;
            Ok::<_, Error>(Json(subsonic::ok(payload)))
        };
        api = api
            .route(&format!("/rest/{}", spec.endpoint), rest(handler))
            .route(&format!("/rest/{}.view", spec.endpoint), rest(handler));
    }
    api
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    /// En relais, les headers hop-by-hop du membre ne sont jamais copiés dans
    /// la réponse au client (un `transfer-encoding: chunked` recopié produirait
    /// une réponse mal formée — « erreur réseau » côté client).
    #[test]
    fn forwardable_headers_exclut_les_hop_by_hop() {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("audio/mpeg"));
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from_static("24"));
        headers.insert(
            header::CONTENT_RANGE,
            HeaderValue::from_static("bytes 0-9/24"),
        );
        headers.insert(
            header::TRANSFER_ENCODING,
            HeaderValue::from_static("chunked"),
        );
        headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
        headers.insert(
            header::HeaderName::from_static("keep-alive"),
            HeaderValue::from_static("timeout=5"),
        );
        let kept: Vec<&str> = forwardable_headers(&headers)
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        assert!(kept.contains(&"content-type"));
        assert!(kept.contains(&"content-length"));
        assert!(kept.contains(&"content-range"));
        for hop in ["transfer-encoding", "connection", "keep-alive"] {
            assert!(!kept.contains(&hop), "hop-by-hop '{hop}' filtré");
        }
    }
}
