//! Interface d'administration (ADR 0009 et 0014) : pages HTML sous `/admin`,
//! mire de connexion et session par cookie, sans JavaScript.

mod manage;
mod session;

use std::time::Instant;

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Form, Router};
use serde::Deserialize;

use crate::app::AppState;
use crate::config::UserConfig;
use crate::domain::MemberId;
use crate::error::{Error, Result};
use crate::index::model::{MemberScan, ScanStatus};
use crate::registry::member::Member;
use crate::registry::status::MemberStatus;

pub use session::Sessions;

const COOKIE: &str = "subnet_admin";
const STYLE: &str = include_str!("admin/style.css");
const INTER: &[u8] = include_bytes!("admin/inter-latin.woff2");
const FRAUNCES: &[u8] = include_bytes!("admin/fraunces-latin.woff2");

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin", get(page).post(act))
        // Sinon le repli Subsonic répond « credentials invalides » au navigateur.
        .route("/admin/", get(|| async { Redirect::to("/admin") }))
        .route("/admin/bibliotheques", post(manage::library))
        .route("/admin/comptes", post(manage::account))
        .route("/admin/connexion", post(login))
        .route("/admin/deconnexion", post(logout))
        .route(
            "/admin/polices/inter.woff2",
            get(|state| font(state, INTER)),
        )
        .route(
            "/admin/polices/fraunces.woff2",
            get(|state| font(state, FRAUNCES)),
        )
}

/// Sans administrateur déclaré, l'interface n'existe pas.
fn enabled(state: &AppState) -> bool {
    state.accounts().users.iter().any(|u| u.admin)
}

async fn font(State(state): State<AppState>, bytes: &'static [u8]) -> Response {
    if !enabled(&state) {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [
            (header::CONTENT_TYPE, "font/woff2"),
            (header::CACHE_CONTROL, "max-age=604800"),
        ],
        bytes,
    )
        .into_response()
}

fn session_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

/// Administrateur de la session présentée.
fn session_admin(state: &AppState, headers: &HeaderMap) -> Option<String> {
    state
        .sessions
        .admin(session_token(headers)?, Instant::now())
}

/// Retour à `/admin` avec le cookie de session posé (ou effacé).
fn with_cookie(value: &str, max_age: u64) -> Response {
    let cookie = format!(
        "{COOKIE}={value}; Path=/admin; Max-Age={max_age}; HttpOnly; Secure; SameSite=Strict"
    );
    ([(header::SET_COOKIE, cookie)], Redirect::to("/admin")).into_response()
}

#[derive(Deserialize)]
struct Login {
    username: String,
    password: String,
}

async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<Login>,
) -> Response {
    if !enabled(&state) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let accounts = state.accounts();
    let known = accounts.is_admin(&form.username)
        && accounts.check_password(&form.username, &form.password);
    if !known {
        // Ni nom ni mot de passe au journal ; le 401 alimente fail2ban.
        tracing::warn!("connexion à l'administration refusée");
        return respond(
            StatusCode::UNAUTHORIZED,
            login_page(Some("Identifiant ou mot de passe refusé.")),
        );
    }
    tracing::info!(admin = form.username, "connexion à l'administration");
    let token = state.sessions.open(&form.username, Instant::now());
    with_cookie(&token, session::TTL.as_secs())
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(token) = session_token(&headers) {
        state.sessions.close(token);
    }
    with_cookie("", 0)
}

/// Protection CSRF, en plus de `SameSite=Strict` : un formulaire n'est accepté
/// que s'il vient de cette page.
fn same_origin(headers: &HeaderMap) -> bool {
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    match (text(header::ORIGIN), text(header::HOST)) {
        (Some(origin), Some(host)) => origin.split_once("://").is_some_and(|(_, o)| o == host),
        _ => false,
    }
}

async fn page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !enabled(&state) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Some(admin) = session_admin(&state, &headers) else {
        return respond(StatusCode::OK, login_page(None));
    };
    match render(&state, &admin, None).await {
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
    if !enabled(&state) {
        return StatusCode::NOT_FOUND.into_response();
    }
    // Session absente ou expirée : retour à la mire, sans rien faire.
    let Some(admin) = session_admin(&state, &headers) else {
        return Redirect::to("/admin").into_response();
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
            match render(&state, &admin, Some(&e.to_string())).await {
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
                "default-src 'none'; style-src 'unsafe-inline'; font-src 'self'; form-action 'self'; frame-ancestors 'none'",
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

/// Squelette commun des deux pages.
fn document(title: &str, class: &str, body: &str) -> String {
    format!(
        "<!DOCTYPE html><html lang=\"fr\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta name=\"theme-color\" content=\"#0c0c0e\">\
         <meta name=\"robots\" content=\"noindex, nofollow\">\
         <title>{title}</title><style>{STYLE}</style><body class=\"{class}\">{body}"
    )
}

const LOGO: &str =
    "<div class=\"logo\"><div class=\"disque\"></div><div>Sub<span>net</span></div></div>";

fn login_page(error: Option<&str>) -> String {
    let error = error.map(escape).unwrap_or_default();
    document(
        "Subnet · connexion",
        "mire",
        &format!(
            "<form method=\"post\" action=\"/admin/connexion\">{LOGO}\
             <label for=\"username\">Identifiant</label>\
             <input id=\"username\" name=\"username\" autocomplete=\"username\" autocapitalize=\"none\" \
             spellcheck=\"false\" required autofocus>\
             <label for=\"password\">Mot de passe</label>\
             <input id=\"password\" name=\"password\" type=\"password\" autocomplete=\"current-password\" required>\
             <button class=\"plein\">Entrer</button>\
             <p class=\"alerte\" role=\"alert\">{error}</p>\
             <small>Administration.</small></form>"
        ),
    )
}

/// État affiché : classe de la pastille, libellé, précision.
fn state_of(m: &Member) -> (&'static str, &'static str, &'static str) {
    if m.disabled {
        return ("desactive", "Désactivée", "masquée des applications");
    }
    match m.status {
        MemberStatus::Up => ("actif", "Active", "OpenSubsonic"),
        MemberStatus::Degraded => ("degrade", "Dégradée", "Subsonic de base"),
        MemberStatus::Down => ("injoignable", "Injoignable", "ne répond pas"),
    }
}

/// Entrées d'une bibliothèque d'après son dernier scan. Jamais un `COUNT` de
/// l'index : il en lit des milliers de pages, soit plus de dix secondes sur un
/// disque dur.
fn entries_of(scan: Option<&MemberScan>) -> String {
    let Some(MemberScan {
        status, entries, ..
    }) = scan
    else {
        return "Pas encore scannée".into();
    };
    match status {
        ScanStatus::Complete => format!("{entries} entrées indexées"),
        ScanStatus::Running => format!("Scan en cours : {entries} entrées lues"),
        ScanStatus::Failed => format!("Dernier scan en échec après {entries} entrées lues"),
    }
}

/// Utilisateurs dont `id` est la bibliothèque de rattachement, avec le nom de
/// leur compte sur celle-ci ; lecture seule, jamais le credential.
fn attached(users: &[UserConfig], id: &MemberId) -> String {
    let names: Vec<String> = users
        .iter()
        .filter(|u| u.home_member.as_deref() == Some(id.0.as_str()))
        .map(|u| match &u.home_user {
            Some(account) if account != &u.name => {
                format!("{} (compte {})", escape(&u.name), escape(account))
            }
            _ => escape(&u.name),
        })
        .collect();
    if names.is_empty() {
        return String::new();
    }
    format!(
        "<p class=\"legende-cadre\">Bibliothèque de rattachement de {}</p>",
        names.join(", ")
    )
}

async fn render(state: &AppState, admin: &str, error: Option<&str>) -> Result<String> {
    let mut members = state.registry.members().await;
    let order = state.registry.manifest_order();
    members.sort_by_key(|m| order.iter().position(|x| x == &m.id));
    let accounts = state.accounts();
    // Sans clé pour les chiffrer, ni compte ni accès ne s'enregistre ici.
    let managing = state.config.accounts_key_file.is_some();
    let scans = state.store.all_scans().await?;
    let mut cards = String::new();
    for m in &members {
        let id = escape(&m.id.0);
        let entries = entries_of(scans.iter().find(|s| s.member == m.id));
        let (class, label, detail) = state_of(m);
        let (action, button, style) = if m.disabled {
            ("enable", "Réactiver", "plein")
        } else {
            ("disable", "Désactiver", "")
        };
        let attached = attached(&accounts.users, &m.id);
        let frame = if attached.is_empty() { "" } else { "rattachee" };
        cards.push_str(&format!(
            "<article class=\"{frame}\">{attached}<div class=\"identite\"><h2>{id}</h2><p>{url}</p><p>{entries}</p></div>\
             <div class=\"etat {class}\"><span class=\"pastille\"></span>{label}<small>{detail}</small></div>\
             <form class=\"actions\" method=\"post\" action=\"/admin\">\
             <input type=\"hidden\" name=\"id\" value=\"{id}\">\
             <button class=\"{style}\" name=\"action\" value=\"{action}\">{button}</button></form>\
             <details><summary>Supprimer…</summary><form method=\"post\" action=\"/admin\">\
             <input type=\"hidden\" name=\"id\" value=\"{id}\">\
             <input name=\"confirm\" placeholder=\"retaper {id}\" aria-label=\"retaper {id}\" required autocomplete=\"off\">\
             <button class=\"danger\" name=\"action\" value=\"remove\">Supprimer</button></form></details>{access}</article>",
            access = if managing { manage::access_form(m) } else { String::new() },
            url = escape(&m.url),
        ));
    }
    let error = error
        .map(|e| format!("<p class=\"alerte\" role=\"alert\">{}</p>", escape(e)))
        .unwrap_or_default();
    let admin_name = admin;
    let admin = escape(admin);
    let link = state
        .config
        .mediatheque_url
        .as_deref()
        .map(|url| {
            format!(
                "<a href=\"{}\" rel=\"noreferrer\">Médiathèque</a>",
                escape(url)
            )
        })
        .unwrap_or_default();
    let (add, people) = if managing {
        (
            manage::add_library_form(),
            manage::accounts_section(&accounts, &members, admin_name),
        )
    } else {
        let note = "<p class=\"note\">Pour ajouter une bibliothèque ou gérer les comptes ici, \
                    renseigner accounts_key_file dans la configuration.</p>";
        (note.to_string(), String::new())
    };
    Ok(document(
        "Subnet · administration",
        "",
        &format!(
            "<header>{LOGO}<form method=\"post\" action=\"/admin/deconnexion\">{link}<span>{admin}</span>\
             <button>Se déconnecter</button></form></header><main><h1>Bibliothèques</h1>\
             <p class=\"sous\">Les serveurs réunis par ce hub.</p>\
             <ul class=\"legende\"><li class=\"actif\"><span class=\"pastille\"></span>Active</li>\
             <li class=\"degrade\"><span class=\"pastille\"></span>Dégradée</li>\
             <li class=\"desactive\"><span class=\"pastille\"></span>Désactivée</li>\
             <li class=\"injoignable\"><span class=\"pastille\"></span>Injoignable</li></ul>\
             {error}{cards}{add}<p class=\"note\">Désactiver masque les morceaux et garde l'index. Supprimer \
             retire la bibliothèque du hub et purge son index.</p>{people}</main>",
        ),
    ))
}
