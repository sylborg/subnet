//! Interface d'administration des bibliothèques (ADR 0009) : pages HTML sous
//! `/admin`, HTTP Basic, sans JavaScript.

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Router};
use base64::prelude::{Engine, BASE64_STANDARD};
use serde::Deserialize;

use crate::app::AppState;
use crate::domain::MemberId;
use crate::error::{Error, Result};
use crate::registry::tokens_equal;

pub fn routes() -> Router<AppState> {
    Router::new().route("/admin", get(page).post(act))
}

/// Nom de l'administrateur authentifié, ou la réponse de refus. Sans
/// administrateur déclaré, l'interface n'existe pas (404).
fn authenticate(state: &AppState, headers: &HeaderMap) -> std::result::Result<String, Response> {
    let mut admins = state.config.users.iter().filter(|u| u.admin).peekable();
    if admins.peek().is_none() {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    let credentials = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Basic "))
        .and_then(|v| BASE64_STANDARD.decode(v).ok())
        .and_then(|v| String::from_utf8(v).ok());
    if let Some((name, password)) = credentials.as_deref().and_then(|c| c.split_once(':')) {
        if admins.any(|u| {
            u.name == name
                && u.password
                    .as_deref()
                    .is_some_and(|p| tokens_equal(p, password))
        }) {
            return Ok(name.to_string());
        }
    }
    Err((
        StatusCode::UNAUTHORIZED,
        [(
            header::WWW_AUTHENTICATE,
            "Basic realm=\"Subnet\", charset=\"UTF-8\"",
        )],
    )
        .into_response())
}

/// Protection CSRF : le navigateur renvoie seul les identifiants Basic, une
/// action n'est donc acceptée que si elle vient de cette page.
fn same_origin(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    match (text(header::ORIGIN), text(header::HOST)) {
        (Some(origin), Some(host)) => origin.split_once("://").is_some_and(|(_, o)| o == host),
        _ => false,
    }
}

async fn page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(refusal) = authenticate(&state, &headers) {
        return refusal;
    }
    match render(&state, None).await {
        Ok(html) => respond(StatusCode::OK, html),
        Err(e) => e.into_response(),
    }
}

#[derive(Deserialize)]
struct Action {
    action: String,
    id: String,
    #[serde(default)]
    confirm: String,
}

async fn act(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<Action>,
) -> Response {
    let admin = match authenticate(&state, &headers) {
        Ok(name) => name,
        Err(refusal) => return refusal,
    };
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let id = MemberId(form.id);
    let done = match form.action.as_str() {
        "enable" => state.set_member_enabled(&id, true).await,
        "disable" => state.set_member_enabled(&id, false).await,
        "remove" if form.confirm == id.0 => state.remove_member(&id).await,
        "remove" => Err(Error::BadRequest(
            "suppression non confirmée : retapez l'identifiant exact".into(),
        )),
        _ => Err(Error::BadRequest("action inconnue".into())),
    };
    match done {
        Ok(()) => {
            tracing::info!(admin, member = %id, action = form.action, "action d'administration");
            Redirect::to("/admin").into_response()
        }
        Err(e) => {
            tracing::warn!(admin, member = %id, action = form.action, error = %e, "action d'administration refusée");
            match render(&state, Some(&e.to_string())).await {
                Ok(html) => respond(StatusCode::BAD_REQUEST, html),
                Err(e) => e.into_response(),
            }
        }
    }
}

fn respond(status: StatusCode, html: String) -> Response {
    (
        status,
        [
            (header::CACHE_CONTROL, "no-store"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'",
            ),
        ],
        Html(html),
    )
        .into_response()
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

async fn render(state: &AppState, error: Option<&str>) -> Result<String> {
    let mut members = state.registry.members().await;
    let order = state.registry.manifest_order();
    members.sort_by_key(|m| order.iter().position(|x| x == &m.id));
    let mut rows = String::new();
    for m in members {
        let id = escape(&m.id.0);
        let entries = state.store.count_member(&m.id).await?;
        let (health, action, label) = if m.disabled {
            ("désactivée".to_string(), "enable", "Réactiver")
        } else {
            (m.status.to_string(), "disable", "Désactiver")
        };
        rows.push_str(&format!(
            "<tr><td>{id}</td><td>{url}</td><td>{health}</td><td>{entries}</td><td>\
             <form method=\"post\" action=\"/admin\"><input type=\"hidden\" name=\"id\" value=\"{id}\">\
             <button name=\"action\" value=\"{action}\">{label}</button></form>\
             <form method=\"post\" action=\"/admin\"><input type=\"hidden\" name=\"id\" value=\"{id}\">\
             <input name=\"confirm\" placeholder=\"retaper {id}\" required autocomplete=\"off\">\
             <button name=\"action\" value=\"remove\">Supprimer</button></form></td></tr>",
            url = escape(&m.url),
        ));
    }
    let error = error
        .map(|e| format!("<p role=\"alert\"><strong>{}</strong></p>", escape(e)))
        .unwrap_or_default();
    Ok(format!(
        "<!DOCTYPE html><html lang=\"fr\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <title>Subnet · bibliothèques</title>\
         <style>body{{font-family:system-ui;margin:1rem}}table{{border-collapse:collapse}}\
         td,th{{border:1px solid #888;padding:.4rem;text-align:left}}form{{margin:.2rem 0}}</style>\
         <h1>Bibliothèques</h1>{error}<div style=\"overflow-x:auto\"><table>\
         <tr><th>Identifiant</th><th>Adresse</th><th>Santé</th><th>Entrées</th><th>Actions</th></tr>\
         {rows}</table></div>\
         <p>Désactiver masque les morceaux et garde l'index. Supprimer retire la bibliothèque du \
         cluster et purge son index ; la remettre se fait en ligne de commande.</p></html>"
    ))
}
