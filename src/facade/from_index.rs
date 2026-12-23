//! Sérialisation des entrées de l'index global en réponses Subsonic
//! (issue #14 / D2, ADR 0003 option 1) : le browse fédéré
//! (`getArtists`, `getArtist`, `getAlbumList*`, `getAlbum`) est servi
//! **depuis l'index seul** — tous les identifiants exposés sont des IDs
//! composés `membre.idLocal` (invariant §1, ADR 0001).

use std::collections::{BTreeMap, HashMap};

use serde_json::{json, Value};

use crate::domain::{ComposedId, LocalId, MemberId};
use crate::index::model::IndexEntry;

/// Champs communs optionnels de la spec (year, musicBrainzId, track,
/// discNumber, duration, created), posés seulement s'ils sont connus — le
/// MBID n'est jamais un identifiant de contenu : il est transmis tel quel.
fn with_meta(v: &mut Value, e: &IndexEntry) {
    let m = &e.media;
    for (key, val) in [
        ("year", e.year),
        ("track", m.track),
        ("discNumber", m.disc),
        ("duration", m.duration),
    ] {
        if let Some(n) = val {
            v[key] = json!(n);
        }
    }
    if let Some(created) = &m.created {
        v["created"] = json!(created);
    }
    // La pochette annoncée par le membre, jamais déduite de l'id.
    if let Some(cover) = &e.media.cover_art {
        v["coverArt"] = json!(composed(&e.member, &LocalId(cover.clone())));
    }
    if let Some(mbid) = &e.mbid {
        v["musicBrainzId"] = json!(mbid.to_string());
    }
}

/// ID composé `membre.idLocal` d'une occurrence.
fn composed(member: &MemberId, local: &LocalId) -> String {
    ComposedId::new(member.clone(), local.clone()).to_string()
}

/// Artiste (`ArtistID3`) : `id` composé ; `albumCount` quand
/// connu (détail `getArtist`), omis sinon (champ optionnel de la spec).
pub fn artist_json(e: &IndexEntry, album_count: Option<i64>) -> Value {
    let id = composed(&e.member, &e.local_id);
    let mut v = json!({
        "id": id,
        "name": e.title,
    });
    if let Some(n) = album_count {
        v["albumCount"] = json!(n);
    }
    with_meta(&mut v, e);
    v
}

/// Album (`AlbumID3`) : `artistId` = parent local (artiste) composé ;
/// `songCount` posé quand connu (nombre de morceaux de l'album, lu dans
/// l'index) — les clients affichent « 0 morceaux » quand le champ manque.
pub fn album_json(e: &IndexEntry, song_count: Option<i64>) -> Value {
    let id = composed(&e.member, &e.local_id);
    let mut v = json!({
        "id": id,
        "name": e.title,
        "artist": e.artist,
    });
    if let Some(n) = song_count {
        v["songCount"] = json!(n);
    }
    if let Some(parent) = &e.parent_local_id {
        v["artistId"] = json!(composed(&e.member, parent));
    }
    with_meta(&mut v, e);
    v
}

/// Préfixe des ids de dossier artiste (`getIndexes`, `getMusicDirectory`).
pub const ARTIST_DIR: &str = "artist:";

/// Transforme l'`id` d'un artiste en id de dossier.
pub fn as_artist_directory(artist: &mut Value) {
    if let Some(id) = artist["id"].as_str() {
        artist["id"] = json!(format!("{ARTIST_DIR}{id}"));
    }
}

/// Album vu comme un dossier (`Child`, clients sans ID3).
pub fn album_directory_json(e: &IndexEntry, song_count: Option<i64>) -> Value {
    let mut v = album_json(e, song_count);
    v["isDir"] = json!(true);
    v["title"] = json!(e.title);
    v["album"] = json!(e.title);
    if let Some(parent) = &e.parent_local_id {
        v["parent"] = json!(format!("{ARTIST_DIR}{}", composed(&e.member, parent)));
    }
    v
}

/// Morceau (`Child`) : `parent`/`albumId` = album local composé.
pub fn song_json(e: &IndexEntry) -> Value {
    let id = composed(&e.member, &e.local_id);
    let mut v = json!({
        "id": id,
        "isDir": false,
        "title": e.title,
        "album": e.album,
        "artist": e.artist,
    });
    if let Some(parent) = &e.parent_local_id {
        let parent = composed(&e.member, parent);
        v["parent"] = json!(parent);
        v["albumId"] = json!(parent);
    }
    with_meta(&mut v, e);
    v
}

/// Payload `getArtists` : `artists.index[]`, groupes alphabétiques par
/// première lettre (les caractères non alphabétiques tombent dans `#`).
/// `albumCount` est posé quand connu (`album_counts`, clé `(member, local_id)`)
/// — sinon les clients affichent « 0 albums » dans la liste.
pub fn artists_payload(
    artists: &[IndexEntry],
    album_counts: &HashMap<(MemberId, LocalId), i64>,
) -> Value {
    let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for a in artists {
        let letter = a
            .title
            .chars()
            .next()
            .map(|c| c.to_uppercase().next().unwrap_or(c).to_string())
            .filter(|l| l.chars().next().is_some_and(|c| c.is_alphabetic()))
            .unwrap_or_else(|| "#".to_string());
        let count = album_counts
            .get(&(a.member.clone(), a.local_id.clone()))
            .copied();
        groups
            .entry(letter)
            .or_default()
            .push(artist_json(a, count));
    }
    let index: Vec<Value> = groups
        .into_iter()
        .map(|(name, artist)| json!({ "name": name, "artist": artist }))
        .collect();
    json!({ "artists": { "ignoredArticles": "The", "index": index } })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{LocalId, MemberId, MusicBrainzId};
    use crate::index::model::{EntryKind, MatchStatus};

    fn entry(kind: EntryKind, local: &str, title: &str, parent: Option<&str>) -> IndexEntry {
        IndexEntry {
            kind,
            mbid: None,
            member: MemberId("nas".into()),
            local_id: LocalId(local.into()),
            parent_local_id: parent.map(|p| LocalId(p.into())),
            title: title.into(),
            artist: "Artiste A".into(),
            album: "Album Un".into(),
            year: Some(2020),
            match_status: MatchStatus::Heuristic,
            entry_key: String::new(),
            score: None,
            media: Default::default(),
        }
    }

    #[test]
    fn song_json_compose_les_ids_avec_provenance() {
        let mut e = entry(EntryKind::Track, "so-1", "Love Song", Some("al-1"));
        e.media.cover_art = Some("42".into());
        let v = song_json(&e);
        assert_eq!(v["id"], "nas.so-1");
        assert_eq!(v["parent"], "nas.al-1");
        assert_eq!(v["albumId"], "nas.al-1");
        assert_eq!(v["coverArt"], "nas.42");
        assert_eq!(v["title"], "Love Song");
        assert_eq!(v["album"], "Album Un");
        assert_eq!(v["artist"], "Artiste A");
        assert_eq!(v["year"], 2020);
        assert!(v.get("musicBrainzId").is_none());
    }

    #[test]
    fn song_json_avec_mbid_et_sans_parent() {
        let mut e = entry(EntryKind::Track, "so-9", "Solo", None);
        e.mbid = Some(MusicBrainzId("mbid-9".into()));
        let v = song_json(&e);
        assert_eq!(v["musicBrainzId"], "mbid-9");
        assert!(v.get("parent").is_none(), "pas de parent = pas d'albumId");
    }

    #[test]
    fn album_json_artist_id_composé() {
        let e = entry(EntryKind::Album, "al-1", "Album Un", Some("ar-1"));
        let v = album_json(&e, Some(3));
        assert_eq!(v["id"], "nas.al-1");
        assert_eq!(v["name"], "Album Un");
        assert_eq!(v["artistId"], "nas.ar-1");
        assert!(v.get("coverArt").is_none(), "non annoncée : omise");
        assert_eq!(v["songCount"], 3);
        assert!(album_json(&e, None).get("songCount").is_none());
    }

    #[test]
    fn artists_payload_groupe_par_lettre_avec_album_count() {
        let artists = vec![
            entry(EntryKind::Artist, "ar-1", "Alpha", None),
            entry(EntryKind::Artist, "ar-2", "Beta", None),
            entry(EntryKind::Artist, "ar-3", "123 Oranges", None),
        ];
        // albumCount renseigné quand le compte est connu, omis sinon.
        let counts: HashMap<(MemberId, LocalId), i64> =
            [((MemberId("nas".into()), LocalId("ar-1".into())), 3)]
                .into_iter()
                .collect();
        let v = artists_payload(&artists, &counts);
        let index = v["artists"]["index"].as_array().unwrap();
        let names: Vec<&str> = index.iter().map(|g| g["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["#", "A", "B"]);
        let a = &index[1]["artist"][0];
        assert_eq!(a["id"], "nas.ar-1");
        assert_eq!(a["name"], "Alpha");
        assert_eq!(a["albumCount"], 3, "albumCount de la liste");
        assert!(
            index[2]["artist"][0].get("albumCount").is_none(),
            "albumCount omis quand le compte est inconnu"
        );
        let with_count = artist_json(&artists[0], Some(3));
        assert_eq!(with_count["albumCount"], 3);
    }
}
