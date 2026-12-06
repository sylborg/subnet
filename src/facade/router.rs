//! Routes de la facade OpenSubsonic (`/rest/*`) + endpoint de fédération `/notify`.
//!
//! v1 (profondeur 1) : les endpoints noyau sont acheminés vers les membres
//! sains (proxy + réécriture des IDs en IDs composés, cf. [`super::proxy`]) ;
//! `stream`/`download` passent par le routeur de flux (302 signée / relais).

use std::collections::HashMap;

use axum::body::Body;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Redirect, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};

use crate::app::AppState;
use crate::domain::ComposedId;
use crate::error::{Error, Result};
use crate::identity::HubUser;
use crate::stream::router::StreamDecision;

use super::proxy;
use super::subsonic;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/rest/ping", get(ping))
        .route("/rest/ping.view", get(ping))
        .route(
            "/rest/getOpenSubsonicExtensions",
            get(open_subsonic_extensions),
        )
        .route(
            "/rest/getOpenSubsonicExtensions.view",
            get(open_subsonic_extensions),
        )
        .route("/rest/getArtists", get(get_artists))
        .route("/rest/getArtists.view", get(get_artists))
        .route("/rest/getArtist", get(get_artist))
        .route("/rest/getArtist.view", get(get_artist))
        .route("/rest/getAlbumList", get(get_album_list))
        .route("/rest/getAlbumList.view", get(get_album_list))
        .route("/rest/getAlbumList2", get(get_album_list))
        .route("/rest/getAlbumList2.view", get(get_album_list))
        .route("/rest/getAlbum", get(get_album))
        .route("/rest/getAlbum.view", get(get_album))
        .route("/rest/search3", get(search3))
        .route("/rest/search3.view", get(search3))
        .route("/rest/stream", get(stream))
        .route("/rest/stream/{id}", get(stream_by_id))
        // v1 : download = stream
        .route("/rest/download/{id}", get(stream_by_id))
        .route("/rest/getCoverArt", get(cover_art))
        .route("/rest/getCoverArt/{id}", get(cover_art_by_id))
        .route("/notify", post(notify))
        .with_state(state)
}

async fn ping(State(_state): State<AppState>) -> Json<Value> {
    Json(subsonic::ok(json!({
        "serverVersion": env!("CARGO_PKG_VERSION"),
        "openSubsonic": true
    })))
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

/// `getArtists` : fan-out vers les membres sains, index fusionnés par nom.
async fn get_artists(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let members = proxy::healthy_members(&state).await?;
    let forward = proxy::forward_params(&params);
    let mut acc = json!({});
    for member in members {
        let mut payload = member
            .client()
            .call_raw("getArtists.view", &forward)
            .await?;
        proxy::rewrite_ids(&mut payload, &member.id);
        proxy::merge_artists(&mut acc, payload);
    }
    Ok(Json(subsonic::ok(acc)))
}

/// `getArtist?id=<id composé>` : acheminé vers le membre propriétaire.
async fn get_artist(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let member = proxy::owner_member(&state, &requested_id(&params)?).await?;
    let mut forward = proxy::forward_params(&params);
    forward.retain(|(k, _)| k != "id");
    forward.push(("id".to_string(), requested_id(&params)?.local.0));
    let mut payload = member.client().call_raw("getArtist.view", &forward).await?;
    proxy::rewrite_ids(&mut payload, &member.id);
    Ok(Json(subsonic::ok(payload)))
}

/// `getAlbumList` / `getAlbumList2` : fan-out vers les membres sains.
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
    let members = proxy::healthy_members(&state).await?;
    let forward = proxy::forward_params(&params);
    let mut acc = json!({});
    for member in members {
        let mut payload = member
            .client()
            .call_raw(&format!("{endpoint}.view"), &forward)
            .await?;
        proxy::rewrite_ids(&mut payload, &member.id);
        proxy::merge_album_list(&mut acc, key, payload);
    }
    Ok(Json(subsonic::ok(acc)))
}

/// `getAlbum?id=<id composé>` : acheminé vers le membre propriétaire.
async fn get_album(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let id = requested_id(&params)?;
    let member = proxy::owner_member(&state, &id).await?;
    let mut forward = proxy::forward_params(&params);
    forward.retain(|(k, _)| k != "id");
    forward.push(("id".to_string(), id.local.0));
    let mut payload = member.client().call_raw("getAlbum.view", &forward).await?;
    proxy::rewrite_ids(&mut payload, &member.id);
    Ok(Json(subsonic::ok(payload)))
}

/// `search3` : fan-out vers les membres sains, résultats fusionnés et
/// dédoublonnés par ID composé (réconciliation par MBID quand présent,
/// sinon IDs composés distincts — pas de MBID requis).
async fn search3(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let members = proxy::healthy_members(&state).await?;
    let forward = proxy::forward_params(&params);
    let mut acc = json!({ "searchResult3": { "artist": [], "album": [], "song": [] } });
    for member in members {
        let mut payload = member.client().call_raw("search3.view", &forward).await?;
        proxy::rewrite_ids(&mut payload, &member.id);
        proxy::merge_search3(&mut acc, payload);
    }
    Ok(Json(subsonic::ok(acc)))
}

async fn stream(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response> {
    let id = params
        .get("id")
        .cloned()
        .ok_or_else(|| Error::BadRequest("paramètre 'id' requis".into()))?;
    stream_id(state, &id, &params, &headers).await
}

async fn stream_by_id(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response> {
    stream_id(state, &id, &params, &headers).await
}

async fn stream_id(
    state: AppState,
    id: &str,
    params: &HashMap<String, String>,
    headers: &HeaderMap,
) -> Result<Response> {
    let composed = id
        .parse::<ComposedId>()
        .map_err(|e| Error::BadRequest(format!("id invalide '{id}': {e}")))?;
    // v1 : l'utilisateur Hub vient du paramètre standard `u`.
    let user = HubUser(
        params
            .get("u")
            .cloned()
            .unwrap_or_else(|| "anonymous".into()),
    );
    match state.stream.resolve(&composed, &user).await? {
        StreamDecision::RedirectSigned { url } => Ok(Redirect::temporary(&url).into_response()),
        StreamDecision::Relay => {
            let range = headers.get(header::RANGE).and_then(|v| v.to_str().ok());
            let upstream = state.stream.relay(&composed, range).await?;
            Ok(into_axum_response(upstream))
        }
    }
}

/// `getCoverArt?id=<id composé>` : proxy binaire vers le membre propriétaire
/// (les pochettes sont de petits flux ; pas de 302 nécessaire).
async fn cover_art(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response> {
    let id = params
        .get("id")
        .cloned()
        .ok_or_else(|| Error::BadRequest("paramètre 'id' requis".into()))?;
    cover_art_id(state, &id, &params).await
}

async fn cover_art_by_id(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Response> {
    cover_art_id(state, &id, &params).await
}

async fn cover_art_id(
    state: AppState,
    id: &str,
    params: &HashMap<String, String>,
) -> Result<Response> {
    let composed = id
        .parse::<ComposedId>()
        .map_err(|e| Error::BadRequest(format!("id invalide '{id}': {e}")))?;
    let member = proxy::owner_member(&state, &composed).await?;
    let mut extra: Vec<(&str, String)> = vec![("id", composed.local.0.clone())];
    if let Some(size) = params.get("size") {
        extra.push(("size", size.clone()));
    }
    let upstream = member
        .client()
        .fetch_binary("getCoverArt", &extra, None)
        .await?;
    Ok(into_axum_response(upstream))
}

/// Endpoint de fédération : un membre notifie le Hub d'un scan terminé.
async fn notify(State(state): State<AppState>) -> Json<Value> {
    tracing::info!("notify reçu : rescan demandé");
    state.trigger_rescan();
    Json(subsonic::ok(json!({})))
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
