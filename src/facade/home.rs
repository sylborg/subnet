//! Écritures et état utilisateur sur la **bibliothèque de rattachement**
//! (ADR 0005, issue #75) : écoutes, favoris, notes, playlists, file de
//! lecture et signets atterrissent sur le membre de rattachement de
//! l'utilisateur, qui fait foi. Le Hub ne stocke aucun état utilisateur.
//!
//! - Appels avec le **credential délégué** de l'utilisateur sur ce membre,
//!   jamais avec ce que le client a envoyé (invariant §3) ni avec le compte
//!   de service.
//! - Ids composés traduits vers la bibliothèque via l'index ; sans
//!   occurrence, le contenu est hors bibliothèque (code 70, sauf `scrobble`).
//! - Bibliothèque `down` : erreur, jamais de repli sur un autre membre.
//! - Utilisateur sans bibliothèque : écritures refusées (code 50), lectures
//!   d'état vides.

use serde_json::{json, Value};

use crate::app::AppState;
use crate::client::OpenSubsonicClient;
use crate::domain::{ComposedId, MemberId};
use crate::error::{Error, Result};
use crate::identity::HubUser;
use crate::index::model::EntryKind;

use super::proxy;

/// Paramètres d'une requête dans l'ordre, valeurs répétées comprises (`id`
/// multiples de `star`, `songIdToAdd` de `updatePlaylist`…).
pub type Params = Vec<(String, String)>;

/// Bibliothèque de rattachement d'un utilisateur, appelée avec son compte
/// délégué.
pub struct Home {
    member: MemberId,
    client: OpenSubsonicClient,
}

impl Home {
    /// Membre qui porte la bibliothèque.
    pub fn member(&self) -> &MemberId {
        &self.member
    }

    /// `Ok(None)` : utilisateur sans bibliothèque de rattachement (lecture
    /// seule). Bibliothèque `down` : erreur, sans repli (ADR 0005 §6).
    pub async fn of(state: &AppState, user: &HubUser) -> Result<Option<Home>> {
        let accounts = state.accounts();
        let Some(account) = accounts.identity.home_of(user) else {
            return Ok(None);
        };
        let member = state
            .registry
            .get(&account.member)
            .await
            .ok_or_else(|| Error::UnknownMember(account.member.to_string()))?;
        if !member.is_available() {
            return Err(Error::HomeUnavailable(member.id.to_string()));
        }
        Ok(Some(Home {
            client: member.client_as(&account.user_on_member, &account.credential),
            member: member.id,
        }))
    }

    /// Bibliothèque requise (écriture) : code 50 sans bibliothèque.
    pub async fn required(state: &AppState, user: &HubUser) -> Result<Home> {
        Self::of(state, user).await?.ok_or_else(read_only)
    }

    /// Id local sur la bibliothèque d'un id composé (ADR 0005 §3) : tel quel
    /// si l'id est déjà de la bibliothèque ; sinon l'occurrence de la
    /// bibliothèque dans son groupe de réconciliation (la plus petite par id
    /// local) ; `None` si hors bibliothèque.
    pub async fn local_id(
        &self,
        state: &AppState,
        raw: &str,
        kind: EntryKind,
    ) -> Result<Option<String>> {
        let id = parse_id(raw)?;
        if id.member == self.member {
            return Ok(Some(id.local.0));
        }
        let Some(group) = state.query.content_group(&id, kind).await? else {
            return Ok(None);
        };
        Ok(group
            .occurrences
            .into_iter()
            .filter(|e| e.member == self.member)
            .map(|e| e.local_id.0)
            .min())
    }

    /// Appelle `endpoint` avec des paramètres déjà traduits ; réponse
    /// réécrite en IDs composés de la bibliothèque.
    pub async fn call(&self, endpoint: &str, params: &[(String, String)]) -> Result<Value> {
        let mut payload = self.client.call_raw(endpoint, params).await?;
        proxy::rewrite_ids(&mut payload, &self.member);
        Ok(payload)
    }

    /// Seules les playlists de la bibliothèque sont modifiables (code 50).
    /// Un id de playlist ne passe jamais par la traduction via l'index : il
    /// pourrait coïncider avec l'id d'un morceau.
    fn refuse_foreign_playlist(&self, endpoint: &str, params: &Params) -> Result<()> {
        for (k, v) in params {
            if PLAYLIST_TARGETS.contains(&(endpoint, k.as_str()))
                && parse_id(v)?.member != self.member
            {
                return Err(Error::Forbidden(format!(
                    "playlist en lecture seule, hors bibliothèque de rattachement : {v}"
                )));
            }
        }
        Ok(())
    }

    /// Paramètres du client à transmettre (hors auth), les ids de `id_keys`
    /// traduits ; un id hors bibliothèque refuse **toute** la requête
    /// (code 70, ADR 0005 §4).
    async fn translate(
        &self,
        state: &AppState,
        params: &Params,
        id_keys: &[&str],
    ) -> Result<Params> {
        let mut out = Vec::new();
        for (k, v) in proxy::forward_params(params.iter().map(|(k, v)| (k, v))) {
            if !id_keys.contains(&k.as_str()) {
                out.push((k, v));
                continue;
            }
            let kind = match k.as_str() {
                "albumId" => EntryKind::Album,
                "artistId" => EntryKind::Artist,
                _ => EntryKind::Track,
            };
            let local = self.local_id(state, &v, kind).await?.ok_or_else(|| {
                Error::DataNotFound(format!("contenu hors bibliothèque de rattachement : {v}"))
            })?;
            out.push((k, local));
        }
        Ok(out)
    }
}

/// Erreur d'écriture d'un utilisateur sans bibliothèque (code 50).
fn read_only() -> Error {
    Error::Forbidden("aucune bibliothèque de rattachement : lecture seule".into())
}

/// Comportement d'un endpoint quand l'utilisateur n'a pas de bibliothèque
/// de rattachement (ADR 0005 §7).
#[derive(Clone, Copy)]
pub enum NoHome {
    /// Écriture : code 50.
    Forbidden,
    /// Lecture d'état : réponse vide de l'endpoint.
    Empty(fn() -> Value),
}

/// Endpoint servi par la bibliothèque de rattachement : `endpoint` appelé
/// avec les paramètres du client, ids de `id_keys` traduits.
#[derive(Clone, Copy)]
pub struct HomeEndpoint {
    pub endpoint: &'static str,
    pub id_keys: &'static [&'static str],
    pub no_home: NoHome,
}

/// Transmet la requête à la bibliothèque de rattachement (voir
/// [`HomeEndpoint`]).
pub async fn forward(
    state: &AppState,
    user: &HubUser,
    params: Params,
    spec: HomeEndpoint,
) -> Result<Value> {
    let Some(home) = Home::of(state, user).await? else {
        return match spec.no_home {
            NoHome::Forbidden => Err(read_only()),
            NoHome::Empty(empty) => Ok(empty()),
        };
    };
    home.refuse_foreign_playlist(spec.endpoint, &params)?;
    let params = home.translate(state, &params, spec.id_keys).await?;
    home.call(spec.endpoint, &params).await
}

/// Paramètre qui désigne la playlist modifiée, par endpoint d'écriture.
const PLAYLIST_TARGETS: [(&str, &str); 3] = [
    ("createPlaylist", "playlistId"),
    ("updatePlaylist", "playlistId"),
    ("deletePlaylist", "id"),
];

/// `getPlaylists` (ADR 0005 §5) : les playlists de la bibliothèque de
/// rattachement, puis celles des autres membres, vues par leur compte de
/// service et marquées `readonly`. Un autre membre en erreur est sauté.
/// Sans bibliothèque : liste vide.
pub async fn playlists(state: &AppState, user: &HubUser, params: Params) -> Result<Value> {
    let mut all = Vec::new();
    if let Some(home) = Home::of(state, user).await? {
        let params = home.translate(state, &params, &[]).await?;
        all = playlist_list(home.call("getPlaylists", &params).await?);
        for member in state.registry.available_members().await {
            if member.id == home.member {
                continue;
            }
            match member.client().call_raw("getPlaylists", &[]).await {
                Ok(mut payload) => {
                    proxy::rewrite_ids(&mut payload, &member.id);
                    all.extend(playlist_list(payload).into_iter().map(read_only_playlist));
                }
                Err(e) => {
                    tracing::warn!(member = %member.id, error = %e, "playlists du membre ignorées")
                }
            }
        }
    }
    Ok(json!({ "playlists": { "playlist": all } }))
}

/// `getPlaylist` : servie par le membre qui porte l'id — la bibliothèque de
/// rattachement, ou un autre membre en lecture seule.
pub async fn playlist(state: &AppState, user: &HubUser, params: Params) -> Result<Value> {
    let home = Home::of(state, user).await?.ok_or_else(read_only)?;
    let raw = params
        .iter()
        .find(|(k, _)| k == "id")
        .map(|(_, v)| v)
        .ok_or_else(|| Error::BadRequest("paramètre 'id' requis".into()))?;
    let id = parse_id(raw)?;
    if id.member == home.member {
        return home.call("getPlaylist", &[("id".into(), id.local.0)]).await;
    }
    let member = proxy::owner_member(state, &id).await?;
    let mut payload = member
        .client()
        .call_raw("getPlaylist", &[("id".into(), id.local.0)])
        .await?;
    proxy::rewrite_ids(&mut payload, &member.id);
    payload["playlist"] = read_only_playlist(payload["playlist"].take());
    Ok(payload)
}

fn playlist_list(mut payload: Value) -> Vec<Value> {
    match payload["playlists"]["playlist"].take() {
        Value::Array(list) => list,
        _ => Vec::new(),
    }
}

/// Champ OpenSubsonic `readonly` : les clients qui le lisent masquent
/// l'édition.
fn read_only_playlist(mut playlist: Value) -> Value {
    playlist["readonly"] = json!(true);
    playlist
}

fn parse_id(raw: &str) -> Result<ComposedId> {
    raw.parse()
        .map_err(|e| Error::BadRequest(format!("id invalide '{raw}': {e}")))
}

/// `scrobble` (ADR 0005 §4) : les ids hors bibliothèque sont **ignorés**
/// avec leur `time` apparié (les clients réessaient un scrobble en erreur :
/// une erreur permanente bouclerait) ; s'il ne reste rien à transmettre,
/// `ok` sans appel.
pub async fn scrobble(state: &AppState, user: &HubUser, params: Params) -> Result<Value> {
    let home = Home::required(state, user).await?;
    let values = |key: &str| -> Vec<String> {
        params
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .collect()
    };
    let (ids, times) = (values("id"), values("time"));
    if ids.is_empty() {
        return Err(Error::BadRequest("paramètre 'id' requis".into()));
    }
    let mut fwd: Params = proxy::forward_params(params.iter().map(|(k, v)| (k, v)))
        .into_iter()
        .filter(|(k, _)| k != "id" && k != "time")
        .collect();
    let mut kept = 0;
    for (i, id) in ids.iter().enumerate() {
        let Some(local) = home.local_id(state, id, EntryKind::Track).await? else {
            tracing::debug!(id, "scrobble hors bibliothèque de rattachement ignoré");
            continue;
        };
        fwd.push(("id".into(), local));
        if let Some(t) = times.get(i) {
            fwd.push(("time".into(), t.clone()));
        }
        kept += 1;
    }
    if kept == 0 {
        return Ok(json!({}));
    }
    home.call("scrobble", &fwd).await
}
