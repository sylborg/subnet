//! Proxy de la facade vers les membres : forward des endpoints noyau
//! Subsonic 1.13+ (`search3`, `getArtists`, `getArtist`, `getAlbumList*`,
//! `getAlbum`, `getCoverArt`) avec réécriture des identifiants en IDs composés
//! `membre.idLocal` (ADR 0001) et merge des réponses.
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

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::app::AppState;
use crate::domain::{ComposedId, MemberId};
use crate::error::{Error, Result};
use crate::registry::member::Member;

/// Clés portant un identifiant Subsonic à réécrire en ID composé.
const ID_KEYS: [&str; 5] = ["id", "parent", "artistId", "albumId", "coverArt"];

/// Paramètres réservés jamais forwardés vers un membre (auth du client final
/// et params transverses remis par le client du membre).
const RESERVED_PARAMS: [&str; 8] = ["u", "s", "t", "apiKey", "v", "c", "f", "subnetToken"];

/// Paramètres du client final à forwarder tels quels vers le membre.
pub fn forward_params(params: &HashMap<String, String>) -> Vec<(String, String)> {
    params
        .iter()
        .filter(|(k, _)| !RESERVED_PARAMS.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Réécrit récursivement les identifiants d'un payload en IDs composés
/// `membre.idLocal`. Un id local contenant '.' (hors schéma) est laissé tel
/// quel avec un warning : il ne doit pas se produire (IDs natifs Subsonic :
/// `[A-Za-z0-9_-]+`).
pub fn rewrite_ids(value: &mut Value, member: &MemberId) {
    match value {
        Value::Object(map) => {
            for (k, v) in map.iter_mut() {
                if ID_KEYS.contains(&k.as_str()) {
                    if let Value::String(s) = v {
                        if !s.is_empty() && !s.contains('.') {
                            *v = Value::String(format!("{member}.{s}"));
                        } else if !s.is_empty() {
                            tracing::warn!(member = %member, id = %s, "id local hors schéma ('.'), non composé");
                        }
                    }
                } else {
                    rewrite_ids(v, member);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                rewrite_ids(item, member);
            }
        }
        _ => {}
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

/// Fusionne un élément de liste en dédoublonnant par `id`.
fn merge_array_by_id(dst: &mut Vec<Value>, src: &[Value]) {
    for item in src {
        if !dst.iter().any(|x| x.get("id") == item.get("id")) {
            dst.push(item.clone());
        }
    }
}

/// Merge d'un `searchResult3` (artist/album/song) dans l'accumulateur.
pub fn merge_search3(acc: &mut Value, member_payload: Value) {
    let Some(src) = member_payload.get("searchResult3") else {
        return;
    };
    let Some(dst) = acc.get_mut("searchResult3") else {
        *acc = json!({ "searchResult3": src });
        return;
    };
    for key in ["artist", "album", "song"] {
        if let (Some(d), Some(s)) = (dst.get_mut(key), src.get(key).and_then(Value::as_array)) {
            if let Some(darr) = d.as_array_mut() {
                merge_array_by_id(darr, s);
            }
        }
    }
}

/// Merge d'un `artists` (`getArtists`) : index fusionnés par `name`,
/// artistes dédoublonnés par `id`.
pub fn merge_artists(acc: &mut Value, member_payload: Value) {
    let Some(src) = member_payload.get("artists") else {
        return;
    };
    if acc.get("artists").is_none() {
        *acc = json!({ "artists": src });
        return;
    }
    let (Some(dst), Some(src_index)) = (
        acc.pointer_mut("/artists/index"),
        src.get("artists")
            .and_then(|a| a.get("index"))
            .and_then(Value::as_array),
    ) else {
        return;
    };
    let Some(dst_index) = dst.as_array_mut() else {
        return;
    };
    for src_group in src_index {
        let Some(name) = src_group.get("name").cloned() else {
            continue;
        };
        let Some(dst_group) = dst_index.iter_mut().find(|g| g.get("name") == Some(&name)) else {
            dst_index.push(src_group.clone());
            continue;
        };
        if let (Some(d), Some(s)) = (
            dst_group.get_mut("artist").and_then(Value::as_array_mut),
            src_group.get("artist").and_then(Value::as_array),
        ) {
            merge_array_by_id(d, s);
        }
    }
}

/// Merge d'une liste d'albums (`albumList` / `albumList2`) dans la clé `key`.
pub fn merge_album_list(acc: &mut Value, key: &str, member_payload: Value) {
    let Some(src) = member_payload
        .get(key)
        .and_then(|l| l.get("album"))
        .and_then(Value::as_array)
    else {
        return;
    };
    if acc.get(key).is_none() {
        acc[key] = json!({ "album": [] });
    }
    let Some(dst) = acc
        .get_mut(key)
        .and_then(|l| l.get_mut("album"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    merge_array_by_id(dst, src);
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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

    #[test]
    fn rewrite_ids_laisse_un_id_hors_schema() {
        let member = MemberId("nas".into());
        let mut v = json!({ "id": "tr.42" });
        rewrite_ids(&mut v, &member);
        assert_eq!(v["id"], "tr.42");
    }

    #[test]
    fn forward_params_exclut_auth_et_transverse() {
        let mut params = HashMap::new();
        for (k, v) in [
            ("u", "alice"),
            ("s", "x"),
            ("t", "y"),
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

    #[test]
    fn merge_search3_dedup_by_id() {
        let mut acc = json!({ "searchResult3": { "artist": [], "album": [], "song": [] } });
        let p1 = json!({ "searchResult3": { "song": [{ "id": "m.so-1" }, { "id": "m.so-2" }] } });
        let p2 = json!({ "searchResult3": { "song": [{ "id": "m.so-2" }, { "id": "m.so-3" }] } });
        merge_search3(&mut acc, p1);
        merge_search3(&mut acc, p2);
        let songs = acc["searchResult3"]["song"].as_array().unwrap();
        assert_eq!(songs.len(), 3);
    }
}
