//! Proxy de la facade vers les membres : forward des endpoints encore servis
//! par acheminement vers un membre (`search3` temporairement — basculé sur
//! l'index en #15, `getLyrics`/`getLyricsBySongId` en #16, #71, secours de `getCoverArt`) avec
//! réécriture des identifiants en IDs composés `membre.idLocal` (ADR 0001).
//!
//! Le browse fédéré (`getArtists`, `getArtist`, `getAlbumList*`, `getAlbum`)
//! est servi **depuis l'index global** (issue #14 / D2, voir
//! [`super::from_index`]) : plus de fusion JSON multi-membres ici.
//!
//! - Seuls les membres **sains** (`ping` OK) reçoivent des requêtes ; si aucun
//!   n'est sain, la requête échoue proprement (`Error::NoHealthyMember`).
//! - Les paramètres d'auth du client final (`u`/`s`/`t`/`apiKey`/`v`/`c`/`f`)
//!   ne sont jamais retransmis : le client du membre ajoute les credentials
//!   du **compte de service** (invariant : pas de retransmission des
//!   credentials finaux).
//! - Seuls les endpoints du noyau 1.13+ sont appelés (invariant §4) : un
//!   membre qui n'annonce aucune extension OpenSubsonic reste pleinement
//!   servi.

use serde_json::Value;

use crate::app::AppState;
use crate::domain::{ComposedId, MemberId};
use crate::error::{Error, Result};
use crate::registry::member::Member;

/// Clés portant un identifiant Subsonic à réécrire en ID composé (`current` :
/// morceau courant de `playQueue`, ADR 0005).
pub(super) const ID_KEYS: [&str; 6] =
    ["id", "parent", "artistId", "albumId", "coverArt", "current"];

/// Paramètres réservés jamais forwardés vers un membre (auth du client final
/// — y compris `p`, mot de passe clair ou `enc:<hex>` : invariant §3, issue
/// #70 — et params transverses remis par le client du membre).
const RESERVED_PARAMS: [&str; 9] = ["u", "s", "t", "p", "apiKey", "v", "c", "f", "subnetToken"];

/// Paramètres du client final à forwarder tels quels vers le membre.
pub fn forward_params<'a>(
    params: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> Vec<(String, String)> {
    params
        .into_iter()
        .filter(|(k, _)| !RESERVED_PARAMS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Réécrit récursivement les identifiants d'un payload en IDs composés
/// `membre.idLocal`. Un élément dont un id local contient '.' (hors schéma :
/// les IDs natifs Subsonic sont `[A-Za-z0-9_-]+`) est **omis** de la réponse
/// (issue #51 / D8, invariant §1 : jamais d'ID « nu » dans une réponse API) :
/// la clé est supprimée dans un objet, l'élément est retiré d'un tableau.
pub fn rewrite_ids(value: &mut Value, member: &MemberId) {
    rewrite(value, member);
}

/// Retourne `false` si l'élément porte un id local hors schéma : l'appelant
/// (objet parent ou tableau) l'omet alors de la réponse.
fn rewrite(value: &mut Value, member: &MemberId) -> bool {
    match value {
        Value::Object(map) => {
            let mut valide = true;
            let mut a_supprimer: Vec<String> = Vec::new();
            for (k, v) in map.iter_mut() {
                if ID_KEYS.contains(&k.as_str()) {
                    if let Value::String(s) = v {
                        if !s.is_empty() && !s.contains('.') {
                            *v = Value::String(format!("{member}.{s}"));
                        } else if !s.is_empty() {
                            tracing::warn!(member = %member, id = %s, "id local hors schéma ('.'), élément omis");
                            a_supprimer.push(k.clone());
                            valide = false;
                        }
                    }
                } else if !rewrite(v, member) {
                    a_supprimer.push(k.clone());
                }
            }
            for k in a_supprimer {
                map.remove(&k);
            }
            valide
        }
        Value::Array(arr) => {
            let mut gardes = Vec::with_capacity(arr.len());
            for item in arr.iter_mut() {
                if rewrite(item, member) {
                    gardes.push(std::mem::take(item));
                }
            }
            *arr = gardes;
            true
        }
        _ => true,
    }
}

/// Membre propriétaire d'un ID composé, s'il est déclaré et disponible
/// (`down` → esquivé, issue #7).
pub async fn owner_member(state: &AppState, id: &ComposedId) -> Result<Member> {
    let member = state
        .registry
        .get(&id.member)
        .await
        .ok_or_else(|| Error::UnknownMember(id.member.to_string()))?;
    if !member.is_available() {
        return Err(Error::NoHealthyMember);
    }
    Ok(member)
}

/// Membres disponibles du cluster (`up`/`degraded`) ; erreur propre (503)
/// si aucun — la bascule `down` est immédiate, sans erreur côté client.
pub async fn available_members(state: &AppState) -> Result<Vec<Member>> {
    let members = state.registry.available_members().await;
    if members.is_empty() {
        return Err(Error::NoHealthyMember);
    }
    Ok(members)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::HashMap;

    #[test]
    fn rewrite_ids_compose_les_identifiants_connues() {
        let member = MemberId("nas".into());
        let mut v = json!({
            "searchResult3": {
                "artist": [{ "id": "ar-1", "name": "A", "coverArt": "ar-1", "musicBrainzId": "mbid-x" }],
                "album": [{ "id": "al-1", "artistId": "ar-1", "coverArt": "al-1" }],
                "song": [{ "id": "so-1", "parent": "al-1", "albumId": "al-1", "artistId": "ar-1", "title": "T" }]
            }
        });
        rewrite_ids(&mut v, &member);
        let sr = &v["searchResult3"];
        assert_eq!(sr["artist"][0]["id"], "nas.ar-1");
        // coverArt d'un artiste pointe aussi vers un contenu : composé.
        assert_eq!(sr["artist"][0]["coverArt"], "nas.ar-1");
        // Le MBID n'est PAS un identifiant de contenu : jamais touché.
        assert_eq!(sr["artist"][0]["musicBrainzId"], "mbid-x");
        assert_eq!(sr["album"][0]["artistId"], "nas.ar-1");
        assert_eq!(sr["song"][0]["parent"], "nas.al-1");
        assert_eq!(sr["song"][0]["albumId"], "nas.al-1");
        assert_eq!(sr["song"][0]["title"], "T");
    }

    /// Assert récursif : aucun champ identifiant de la réponse n'est un ID
    /// « nu » (tout id string commence par `nas.`).
    fn assert_aucun_id_nu(v: &Value, membre: &str) {
        match v {
            Value::Object(map) => {
                for (k, val) in map {
                    if ID_KEYS.contains(&k.as_str()) {
                        if let Some(s) = val.as_str() {
                            assert!(s.starts_with(&format!("{membre}.")), "ID nu '{s}' en {k}");
                        }
                    } else {
                        assert_aucun_id_nu(val, membre);
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    assert_aucun_id_nu(item, membre);
                }
            }
            _ => {}
        }
    }

    #[test]
    fn rewrite_ids_omet_un_id_hors_schema_dans_un_objet() {
        let member = MemberId("nas".into());
        let mut v = json!({ "id": "tr.42", "name": "X" });
        rewrite_ids(&mut v, &member);
        // La clé id hors schéma est omise (jamais transmise, invariant §1).
        assert!(v.get("id").is_none(), "{v}");
        assert_eq!(v["name"], "X");
    }

    #[test]
    fn rewrite_ids_omet_l_element_hors_schema_d_un_tableau() {
        let member = MemberId("nas".into());
        let mut v = json!({
            "searchResult3": {
                "song": [
                    { "id": "so-1", "parent": "al-1", "title": "ok" },
                    { "id": "tr.42", "parent": "al-1", "title": "hors schéma" }
                ]
            }
        });
        rewrite_ids(&mut v, &member);
        let songs = v["searchResult3"]["song"].as_array().unwrap();
        assert_eq!(songs.len(), 1, "l'élément hors schéma est omis : {v}");
        assert_eq!(songs[0]["id"], "nas.so-1");
        assert_eq!(songs[0]["parent"], "nas.al-1");
        assert_aucun_id_nu(&v, "nas");
    }

    #[test]
    fn rewrite_ids_reponse_sans_aucun_id_nu() {
        let member = MemberId("nas".into());
        let mut v = json!({
            "id": "tr.42",
            "artist": { "id": "ar-1", "coverArt": "ar-1" },
            "album": [
                { "id": "al-1", "artistId": "ar-1" },
                { "id": "x.y", "artistId": "ar-1" }
            ],
            "song": { "id": "so-1", "parent": "al-1", "albumId": "al-1", "artistId": "ar-1" }
        });
        rewrite_ids(&mut v, &member);
        assert_aucun_id_nu(&v, "nas");
        // L'objet racine a perdu sa clé id hors schéma.
        assert!(v.get("id").is_none(), "{v}");
        // L'album hors schéma a été retiré du tableau.
        assert_eq!(v["album"].as_array().unwrap().len(), 1);
        // Les autres IDs sont composés.
        assert_eq!(v["artist"]["id"], "nas.ar-1");
        assert_eq!(v["song"]["id"], "nas.so-1");
    }

    #[test]
    fn forward_params_exclut_auth_et_transverse() {
        let mut params = HashMap::new();
        for (k, v) in [
            ("u", "alice"),
            ("s", "x"),
            ("t", "y"),
            ("p", "enc:deadbeef"),
            ("apiKey", "k"),
            ("v", "1.16.1"),
            ("c", "feishin"),
            ("f", "json"),
            ("subnetToken", "tok"),
            ("query", "love"),
            ("type", "alphabeticalByName"),
            ("size", "10"),
        ] {
            params.insert(k.to_string(), v.to_string());
        }
        let fwd = forward_params(&params);
        assert_eq!(fwd.len(), 3);
        assert!(fwd.contains(&("query".to_string(), "love".to_string())));
        assert!(fwd.contains(&("type".to_string(), "alphabeticalByName".to_string())));
        assert!(fwd.contains(&("size".to_string(), "10".to_string())));
    }
}
