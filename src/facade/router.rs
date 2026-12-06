//! Routes de la facade OpenSubsonic (`/rest/*`) + endpoint de fédération `/notify`.

use std::collections::HashMap;

use axum::body::Body;
use axum::extract::{Path, Query, State};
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

use super::subsonic;

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/rest/ping", get(ping))
        .route("/rest/ping.view", get(ping))
        .route(
            "/rest/getOpenSubsonicExtensions",
            get(open_subsonic_extensions),
        )
        .route("/rest/search3", get(search3))
        .route("/rest/stream", get(stream))
        .route("/rest/stream/{id}", get(stream_by_id))
        // v1 : download = stream
        .route("/rest/download/{id}", get(stream_by_id))
        .route("/notify", post(notify))
        .with_state(state)
}

async fn ping(State(_state): State<AppState>) -> Json<Value> {
    Json(subsonic::ok(json!({
        "serverVersion": env!("CARGO_PKG_VERSION"),
        "openSubsonic": true
    })))
}

async fn open_subsonic_extensions(State(state): State<AppState>) -> Json<Value> {
    let extensions = state.registry.capabilities().await;
    Json(subsonic::ok(
        json!({ "openSubsonicExtensions": extensions }),
    ))
}

async fn search3(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
) -> Result<Json<Value>> {
    let query = params.get("query").cloned().unwrap_or_default();
    let parse = |k: &str, default: i64| {
        params
            .get(k)
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let results = state
        .query
        .search3(
            &query,
            parse("artistCount", 20),
            parse("albumCount", 20),
            parse("songCount", 20),
        )
        .await?;
    Ok(Json(subsonic::ok(json!({ "searchResult3": results }))))
}

async fn stream(
    State(state): State<AppState>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response> {
    let id = params
        .get("id")
        .cloned()
        .ok_or_else(|| Error::Config("paramètre 'id' requis".into()))?;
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
        .map_err(|e| Error::Config(format!("id invalide '{id}': {e}")))?;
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

/// Endpoint de fédération : un membre notifie le Hub d'un scan terminé.
async fn notify(State(state): State<AppState>) -> Json<Value> {
    tracing::info!("notify reçu : rescan demandé");
    state.trigger_rescan();
    Json(subsonic::ok(json!({})))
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
