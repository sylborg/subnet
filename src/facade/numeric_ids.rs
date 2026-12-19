//! Identifiants **numériques** pour l'application Subsonic officielle (ADR
//! 0007) : elle lit les ids comme des nombres (suggestions de recherche) et
//! se ferme sur `membre.idLocal`. Pour ce client seulement, la réponse porte
//! un numéro à la place de chaque id composé, et les numéros de la requête
//! redeviennent des ids composés avant d'atteindre les handlers.

use std::collections::BTreeSet;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde_json::Value;

use crate::app::AppState;
use crate::domain::ComposedId;
use crate::error::Result;

use super::from_index::ARTIST_DIR;
use super::proxy::ID_KEYS;

/// `c=` de l'application Subsonic officielle.
const CLIENT: &str = "c=android";

/// Paramètres de requête qui portent un identifiant.
const ID_PARAMS: [&str; 7] = [
    "id",
    "albumId",
    "artistId",
    "songId",
    "songIdToAdd",
    "playlistId",
    "current",
];

pub async fn numeric_ids(State(state): State<AppState>, mut req: Request, next: Next) -> Response {
    let query = req.uri().query().unwrap_or("");
    if !query.split('&').any(|p| p == CLIENT) {
        return next.run(req).await;
    }
    match to_composed(&state, query).await {
        Ok(query) => {
            if let Ok(uri) = format!("{}?{query}", req.uri().path()).parse::<Uri>() {
                *req.uri_mut() = uri;
            }
        }
        Err(e) => return e.into_response(),
    }
    let resp = next.run(req).await;
    to_numbers(&state, resp)
        .await
        .unwrap_or_else(IntoResponse::into_response)
}

/// Query dont les numéros connus sont remplacés par leur id composé ; le reste
/// est inchangé. Un id composé (`[A-Za-z0-9_.:-]`) n'a rien à encoder.
async fn to_composed(state: &AppState, query: &str) -> Result<String> {
    let mut pairs = Vec::new();
    for pair in query.split('&') {
        let number = pair
            .split_once('=')
            .filter(|(k, _)| ID_PARAMS.contains(k))
            .and_then(|(k, v)| Some((k, v.parse::<i64>().ok()?)));
        let composed = match number {
            Some((key, n)) => state
                .store
                .composed_of_alias(n)
                .await?
                .map(|id| format!("{key}={id}")),
            None => None,
        };
        pairs.push(composed.unwrap_or_else(|| pair.to_string()));
    }
    Ok(pairs.join("&"))
}

/// Remplace les ids composés d'une réponse JSON par leurs numéros ; les autres
/// corps (flux, pochettes) passent inchangés.
async fn to_numbers(state: &AppState, resp: Response) -> Result<Response> {
    let is_json = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("application/json"));
    if !is_json {
        return Ok(resp);
    }
    let (mut parts, body) = resp.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let Ok(mut json) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(Response::from_parts(parts, Body::from(bytes)));
    };
    let mut composed = BTreeSet::new();
    for_each_id(&mut json, &mut |id| {
        composed.insert(id.clone());
    });
    let composed: Vec<String> = composed.into_iter().collect();
    let numbers = state.store.aliases_for(&composed).await?;
    for_each_id(&mut json, &mut |id| {
        if let Some(n) = numbers.get(id.as_str()) {
            *id = n.to_string();
        }
    });
    parts.headers.remove(header::CONTENT_LENGTH);
    Ok(Response::from_parts(parts, Body::from(json.to_string())))
}

/// Applique `f` à chaque id composé, dossiers artiste compris. Les ids locaux
/// au Hub (`0`, dossier racine) n'en sont pas.
fn for_each_id(value: &mut Value, f: &mut impl FnMut(&mut String)) {
    match value {
        Value::Object(map) => {
            for (key, v) in map.iter_mut() {
                match v {
                    Value::String(s) if ID_KEYS.contains(&key.as_str()) => {
                        let id = s.strip_prefix(ARTIST_DIR).unwrap_or(s);
                        if id.parse::<ComposedId>().is_ok() {
                            f(s);
                        }
                    }
                    _ => for_each_id(v, f),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|v| for_each_id(v, f)),
        _ => {}
    }
}
