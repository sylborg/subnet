//! Formulaires de `/admin` : ajouter une bibliothèque, changer son accès,
//! gérer les comptes (ADR 0014). Chaque envoi redemande le mot de passe de
//! l'administrateur : une session volée ne suffit pas.

use std::time::Duration;

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use serde::Deserialize;

use crate::accounts::{Accounts, ManagedHome};
use crate::admin::{Library, MIN_PASSWORD};
use crate::app::AppState;
use crate::config::UserConfig;
use crate::domain::MemberId;
use crate::error::{Error, Result};
use crate::registry::manifest::Credential;
use crate::registry::member::Member;

use super::{enabled, escape, render, respond, same_origin, session_admin};

/// Attente après un mot de passe refusé, en plus de fail2ban.
const REFUSED_PAUSE: Duration = Duration::from_secs(1);

/// Administrateur connecté dont le mot de passe vient d'être redonné ;
/// sinon la réponse à rendre.
async fn confirmed(
    state: &AppState,
    headers: &HeaderMap,
    password: &str,
) -> std::result::Result<String, Response> {
    if !enabled(state) {
        return Err(StatusCode::NOT_FOUND.into_response());
    }
    let Some(admin) = session_admin(state, headers) else {
        return Err(Redirect::to("/admin").into_response());
    };
    if !same_origin(headers) {
        return Err(StatusCode::FORBIDDEN.into_response());
    }
    let accounts = state.accounts();
    if accounts.is_admin(&admin) && accounts.check_password(&admin, password) {
        return Ok(admin);
    }
    tracing::warn!(
        admin,
        "mot de passe refusé pour une action d'administration"
    );
    // Un essai à la fois : le verrou empêche d'en lancer mille en parallèle.
    let lock = state.admin_lock.lock().await;
    tokio::time::sleep(REFUSED_PAUSE).await;
    drop(lock);
    let text = format!(
        "Rien n'a été changé : le dernier champ attend le mot de passe Subnet du compte « {admin} », \
         celui de ta connexion à cette page."
    );
    Err(show(state, &admin, StatusCode::UNAUTHORIZED, &text).await)
}

async fn show(state: &AppState, admin: &str, status: StatusCode, error: &str) -> Response {
    match render(state, admin, Some(error)).await {
        Ok(html) => respond(status, html),
        Err(e) => e.into_response(),
    }
}

/// Retour à la page, ou la page avec le motif du refus.
async fn finish(
    state: &AppState,
    admin: &str,
    action: &str,
    target: &str,
    done: Result<()>,
) -> Response {
    match done {
        Ok(()) => {
            tracing::info!(admin, target, action, "action d'administration");
            Redirect::to("/admin").into_response()
        }
        Err(e) => {
            tracing::warn!(admin, target, action, error = %e, "action d'administration refusée");
            show(state, admin, StatusCode::BAD_REQUEST, &e.to_string()).await
        }
    }
}

fn unknown() -> Error {
    Error::BadRequest("action inconnue".into())
}

#[derive(Deserialize)]
pub(super) struct LibraryForm {
    action: String,
    id: String,
    url: String,
    service_user: String,
    credential_type: String,
    secret: String,
    admin_password: String,
}

pub(super) async fn library(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<LibraryForm>,
) -> Response {
    let admin = match confirmed(&state, &headers, &form.admin_password).await {
        Ok(admin) => admin,
        Err(response) => return response,
    };
    let (action, id) = (form.action.clone(), form.id.trim().to_string());
    let done = save_library(&state, form, &id).await;
    finish(&state, &admin, &action, &id, done).await
}

async fn save_library(state: &AppState, form: LibraryForm, id: &str) -> Result<()> {
    let existing = match form.action.as_str() {
        "ajouter" => false,
        "modifier" => true,
        _ => return Err(unknown()),
    };
    if form.secret.is_empty() {
        return Err(Error::BadRequest("mot de passe ou clé attendu".into()));
    }
    let credential = match form.credential_type.as_str() {
        "password" => Credential::Password(form.secret),
        "api_key" => Credential::ApiKey(form.secret),
        _ => return Err(unknown()),
    };
    let library = Library {
        id: MemberId(id.into()),
        url: form.url,
        service_user: form.service_user.trim().into(),
        credential,
    };
    state.save_library(library, existing).await
}

#[derive(Deserialize)]
pub(super) struct AccountForm {
    action: String,
    name: String,
    #[serde(default)]
    password: String,
    #[serde(default)]
    password_again: String,
    /// Case cochée : présent.
    admin: Option<String>,
    #[serde(default)]
    home_member: String,
    #[serde(default)]
    home_user: String,
    #[serde(default)]
    home_password: String,
    admin_password: String,
}

impl AccountForm {
    /// Rattachement choisi ; compte de même nom par défaut.
    fn home(&self) -> Result<Option<(ManagedHome, String)>> {
        if self.home_member.is_empty() {
            return Ok(None);
        }
        if self.home_password.is_empty() {
            return Err(Error::BadRequest(
                "mot de passe du compte sur sa bibliothèque attendu".into(),
            ));
        }
        let user = match self.home_user.trim() {
            "" => self.name.trim(),
            user => user,
        };
        let home = ManagedHome {
            member: self.home_member.clone(),
            user: user.into(),
        };
        Ok(Some((home, self.home_password.clone())))
    }

    fn new_password(&self) -> Result<&str> {
        if self.password == self.password_again {
            Ok(&self.password)
        } else {
            Err(Error::BadRequest(
                "les deux mots de passe sont différents".into(),
            ))
        }
    }
}

pub(super) async fn account(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<AccountForm>,
) -> Response {
    let admin = match confirmed(&state, &headers, &form.admin_password).await {
        Ok(admin) => admin,
        Err(response) => return response,
    };
    let done = change_account(&state, &form, &admin).await;
    finish(&state, &admin, &form.action, form.name.trim(), done).await
}

async fn change_account(state: &AppState, form: &AccountForm, admin: &str) -> Result<()> {
    let name = form.name.trim();
    match form.action.as_str() {
        "creer" => {
            let (password, home) = (form.new_password()?, form.home()?);
            state
                .create_account(name, password, form.admin.is_some(), home)
                .await
        }
        "mot_de_passe" => state.change_password(name, form.new_password()?).await,
        "rattachement" => state.change_home(name, form.home()?).await,
        "supprimer" if name == admin => Err(Error::BadRequest(
            "impossible de supprimer le compte avec lequel tu es connecté".into(),
        )),
        "supprimer" => state.delete_account(name).await,
        _ => Err(unknown()),
    }
}

// -------------------------------------------------------------------- affichage

/// Dernière ligne de chaque formulaire.
fn confirm(action: &str, button: &str, class: &str) -> String {
    format!(
        "<label>Ton mot de passe Subnet (celui de ta connexion à cette page)<input name=\"admin_password\" type=\"password\" \
         autocomplete=\"current-password\" required></label>\
         <button class=\"{class}\" name=\"action\" value=\"{action}\">{button}</button></form>"
    )
}

fn library_fields(url: &str, user: &str) -> String {
    format!(
        "<label>Adresse<input name=\"url\" type=\"url\" value=\"{}\" placeholder=\"https://musique.exemple.fr\" required></label>\
         <label>Compte de service<input name=\"service_user\" value=\"{}\" autocapitalize=\"none\" autocomplete=\"off\" required></label>\
         <label>Accès par<select name=\"credential_type\"><option value=\"password\">mot de passe</option>\
         <option value=\"api_key\">clé d'API</option></select></label>\
         <label>Mot de passe ou clé de ce compte<input name=\"secret\" type=\"password\" autocomplete=\"new-password\" required></label>",
        escape(url),
        escape(user)
    )
}

pub(super) fn access_form(m: &Member) -> String {
    format!(
        "<details><summary class=\"neutre\">Changer l'accès…</summary>\
         <form class=\"champs\" method=\"post\" action=\"/admin/bibliotheques\">\
         <input type=\"hidden\" name=\"id\" value=\"{}\">{}{}</details>",
        escape(&m.id.0),
        library_fields(&m.url, &m.service_user),
        confirm("modifier", "Essayer et enregistrer", "plein")
    )
}

pub(super) fn add_library_form() -> String {
    format!(
        "<article class=\"ajout\"><details><summary>Ajouter une bibliothèque…</summary>\
         <form class=\"champs\" method=\"post\" action=\"/admin/bibliotheques\">\
         <label>Nom court, définitif<input name=\"id\" maxlength=\"40\" placeholder=\"maison\" \
         autocapitalize=\"none\" autocomplete=\"off\" required></label>{}{}</details></article>",
        library_fields("", ""),
        confirm("ajouter", "Essayer et ajouter", "plein")
    )
}

fn password_fields() -> String {
    let field = |name: &str, label: &str| {
        format!(
            "<label>{label}<input name=\"{name}\" type=\"password\" minlength=\"{MIN_PASSWORD}\" \
             autocomplete=\"new-password\" required></label>"
        )
    };
    field("password", "Mot de passe (10 caractères au moins)")
        + &field("password_again", "Le même, encore une fois")
}

fn home_fields(members: &[Member], user: Option<&UserConfig>) -> String {
    let current = user.and_then(|u| u.home_member.as_deref());
    let mut options = String::from("<option value=\"\">aucune (lecture seule)</option>");
    for m in members.iter().filter(|m| !m.disabled) {
        let id = escape(&m.id.0);
        let selected = if current == Some(m.id.0.as_str()) {
            " selected"
        } else {
            ""
        };
        options.push_str(&format!("<option value=\"{id}\"{selected}>{id}</option>"));
    }
    let account = user.and_then(|u| u.home_user.as_deref()).unwrap_or("");
    format!(
        "<label>Bibliothèque de rattachement<select name=\"home_member\">{options}</select></label>\
         <label>Son compte là-bas (vide : même nom)<input name=\"home_user\" value=\"{}\" \
         autocapitalize=\"none\" autocomplete=\"off\"></label>\
         <label>Mot de passe de ce compte là-bas<input name=\"home_password\" type=\"password\" \
         autocomplete=\"new-password\"></label>",
        escape(account)
    )
}

pub(super) fn accounts_section(accounts: &Accounts, members: &[Member], admin: &str) -> String {
    let form = "<form class=\"champs\" method=\"post\" action=\"/admin/comptes\">";
    let mut cards = String::new();
    for u in &accounts.users {
        let name = escape(&u.name);
        let role = if u.admin { "Administrateur" } else { "Membre" };
        let home = match &u.home_member {
            Some(home) => format!("Favoris et écoutes enregistrés sur {}", escape(home)),
            None => "Lecture seule : aucune bibliothèque de rattachement".into(),
        };
        let hidden = format!("{form}<input type=\"hidden\" name=\"name\" value=\"{name}\">");
        let attach = format!(
            "<details><summary class=\"neutre\">Changer le rattachement…</summary>{hidden}{}{}</details>",
            home_fields(members, Some(u)),
            confirm("rattachement", "Essayer et enregistrer", "plein"),
        );
        let actions = if accounts.managed.contains(&u.name) {
            let delete = if u.name == admin {
                String::new()
            } else {
                format!(
                    "<details><summary>Supprimer…</summary>{hidden}{}</details>",
                    confirm("supprimer", "Supprimer le compte", "danger")
                )
            };
            format!(
                "<details><summary class=\"neutre\">Changer le mot de passe…</summary>{hidden}{}{}</details>\
                 {attach}{delete}",
                password_fields(),
                confirm("mot_de_passe", "Changer", "plein"),
            )
        } else {
            format!(
                "{attach}<p class=\"note large\">Déclaré dans config.toml : nom, mot de passe et \
                 rôle se changent dans ce fichier.</p>"
            )
        };
        cards.push_str(&format!(
            "<article><div class=\"identite\"><h2>{name}</h2><p>{role}</p><p>{home}</p></div>{actions}</article>"
        ));
    }
    format!(
        "<h1 class=\"suite\">Comptes</h1><p class=\"sous\">Les personnes qui se connectent à ce hub.</p>{cards}\
         <article class=\"ajout\"><details><summary>Créer un compte…</summary>{form}\
         <label>Nom<input name=\"name\" maxlength=\"40\" autocapitalize=\"none\" autocomplete=\"off\" required></label>\
         {}{}<label class=\"case\"><input type=\"checkbox\" name=\"admin\" value=\"oui\">Administrateur</label>{}</details></article>",
        password_fields(),
        home_fields(members, None),
        confirm("creer", "Créer le compte", "plein")
    )
}
