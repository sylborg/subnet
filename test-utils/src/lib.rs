//! Stub Subsonic 1.13+ pur (fixture de test, issue #29 / A5).
//!
//! Imite un serveur **Subsonic legacy** : noyau 1.13+ uniquement, auth token
//! `u`/`s`/`t = md5(password+salt)` seule (pas d'`apiKey`), et **aucune**
//! extension OpenSubsonic (`getOpenSubsonicExtensions` → erreur code 0,
//! comme un vrai Subsonic pur qui ne connaît pas l'endpoint).
//!
//! - Utilisé par les tests d'intégration (`tests/a5_subsonic_member.rs`) pour
//!   valider le Hub sans dépendre du réseau domestique (critère CI de l'issue).
//! - Exposé comme binaire (`test-utils/src/bin/subsonic_stub.rs`, `cargo run -p subnet-stub --bin subsonic_stub`) pour valider le Hub
//!   depuis un vrai client (Feishin, DSub…) sans NAS.
//!
//! Le stub **enregistre chaque endpoint appelé** (`StubState::called`) :
//! permet de vérifier qu'aucun appel hors noyau 1.13+ n'est tenté vers un
//! membre sans extensions (critère d'acceptation A5).

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};

use subnet::client::auth::md5_hex;

/// État partagé du stub : mot de passe du compte de service, endpoints appelés,
/// simulation de panne (`fail_ping`).
pub struct StubState {
    pub password: String,
    pub called: Mutex<Vec<String>>,
    /// Requêtes reçues : (endpoint, paramètres query) — permet de vérifier ce
    /// que le Hub forward réellement au membre (ex. jamais `p`, issue #70).
    pub received: Mutex<Vec<(String, HashMap<String, String>)>>,
    pub fail_ping: AtomicBool,
    /// `getAlbum` annonce pour `parent` un dossier et non l'album, comme un
    /// serveur Subsonic à arborescence de fichiers (`albumId` reste juste).
    pub folder_parents: AtomicBool,
    /// Mode OpenSubsonic : `getOpenSubsonicExtensions` répond une liste
    /// d'extensions et l'auth `apiKey` est acceptée (issue #6, B2).
    /// `false` = Subsonic pur : endpoint inconnu (erreur code 0), auth
    /// token legacy seule.
    pub open_subsonic: AtomicBool,
    /// Nombre de prochains appels qui recevront un 504 (simule un reverse
    /// proxy qui coupe, ou un NAS en plein rescan).
    pub fail_first_n: AtomicUsize,
    /// Latence artificielle ajoutée à chaque réponse (ms).
    pub latency_ms: AtomicU64,
    /// Retard du corps de `stream`, en-têtes déjà envoyés.
    pub body_delay_ms: AtomicU64,
    /// Nombre d'albums **générés** (0 = catalogue en dur de 2 albums / 5
    /// morceaux). Ex. 1200 → 12 000 morceaux (critère > 10k, issue #9).
    catalog_albums: AtomicUsize,
    /// Catalogue généré, construit paresseusement au premier accès.
    catalog: Mutex<Option<Arc<Catalog>>>,
    /// Albums ajoutés dynamiquement (test de scan incrémental, issue #9).
    extra_albums: Mutex<Vec<(Value, Vec<Value>)>>,
    /// IDs d'albums supprimés dynamiquement (peut viser le catalogue en dur).
    removed_album_ids: Mutex<HashSet<String>>,
    /// Offsets demandés à `getAlbumList2` (vérifie la pagination / reprise).
    album_list2_offsets: Mutex<Vec<u32>>,
    /// Concurrence courante sur `getAlbumList2` + max observé (vérifie le
    /// verrou un-scan-à-la fois-par-membre, issue #9).
    album_list2_in_flight: AtomicUsize,
    album_list2_max_in_flight: AtomicUsize,
    /// Si `offset >= cette valeur` (et != u32::MAX), `getAlbumList2` ne répond
    /// pas (sleep long) : simule un membre qui coupe en plein scan.
    pub hang_album_list2_from_offset: AtomicU32,
    /// apiKeys acceptées en plus du mot de passe (compte délégué d'un
    /// utilisateur sur sa bibliothèque de rattachement, ADR 0005).
    accepted_api_keys: Mutex<HashSet<String>>,
    /// Requêtes d'état utilisateur reçues (endpoint, paramètres dans l'ordre,
    /// valeurs répétées comprises).
    user_calls: Mutex<Vec<UserCall>>,
    /// Comme Subsonic : `getAlbumList2` refuse `highest`, et les ids de
    /// `getAlbumList` sont ceux des dossiers.
    pub folder_ratings: AtomicBool,
    /// Comme Subsonic : les `coverArt` annoncés diffèrent des ids, et
    /// `getCoverArt` n'accepte qu'eux (un id y désigne un autre média).
    pub opaque_cover_ids: AtomicBool,
    /// Écoutes et notes par compte (`apiKey`) : (album, écoutes, note).
    annotations: Mutex<HashMap<String, Vec<Annotation>>>,
    /// État utilisateur simulé : ce qu'un vrai membre stockerait.
    user_state: Mutex<UserState>,
}

/// (album, écoutes, note) d'un compte.
type Annotation = (String, i64, i64);

/// Requête d'état utilisateur reçue : (endpoint, paramètres dans l'ordre).
pub type UserCall = (String, Vec<(String, String)>);

/// État utilisateur simulé par le stub (écritures de la facade, ADR 0005).
#[derive(Default)]
struct UserState {
    /// Ids du dernier `scrobble` avec `submission=false` (`getNowPlaying`).
    now_playing: Vec<String>,
    /// Favoris : (paramètre `id`/`albumId`/`artistId`, id local).
    starred: Vec<(String, String)>,
    /// Playlists : (id `pl-<n>`, nom, ids des morceaux).
    playlists: Vec<(String, String, Vec<String>)>,
    /// Compteur d'ids de playlist.
    next_playlist: usize,
    /// File de lecture : (ids, morceau courant, position en ms).
    play_queue: Option<(Vec<String>, Option<String>, Option<String>)>,
    /// Signets : (id du morceau, position en ms).
    bookmarks: Vec<(String, String)>,
}

impl UserState {
    fn playlist_mut(&mut self, id: &str) -> Option<&mut (String, String, Vec<String>)> {
        self.playlists.iter_mut().find(|p| p.0 == id)
    }
}

/// Playlist (`Playlist`/`PlaylistWithSongs`) ; morceaux inclus si `entries`.
fn playlist_json((id, name, songs): &(String, String, Vec<String>), entries: bool) -> Value {
    let mut p = json!({ "id": id, "name": name, "songCount": songs.len() });
    if entries {
        p["entry"] = songs.iter().map(|s| user_entry(s)).collect();
    }
    p
}

/// Catalogue généré (gros membre, critère > 10k morceaux de l'issue #9).
struct Catalog {
    albums: Vec<Value>,
    songs_by_album: HashMap<String, Vec<Value>>,
}

impl StubState {
    pub fn new(password: &str) -> Self {
        Self::with_catalog_albums(password, 0)
    }

    pub fn with_catalog_albums(password: &str, catalog_albums: usize) -> Self {
        Self {
            password: password.to_string(),
            called: Mutex::new(Vec::new()),
            received: Mutex::new(Vec::new()),
            fail_ping: AtomicBool::new(false),
            folder_parents: AtomicBool::new(false),
            open_subsonic: AtomicBool::new(false),
            fail_first_n: AtomicUsize::new(0),
            latency_ms: AtomicU64::new(0),
            body_delay_ms: AtomicU64::new(0),
            catalog_albums: AtomicUsize::new(catalog_albums),
            catalog: Mutex::new(None),
            extra_albums: Mutex::new(Vec::new()),
            removed_album_ids: Mutex::new(HashSet::new()),
            album_list2_offsets: Mutex::new(Vec::new()),
            album_list2_in_flight: AtomicUsize::new(0),
            album_list2_max_in_flight: AtomicUsize::new(0),
            hang_album_list2_from_offset: AtomicU32::new(u32::MAX),
            accepted_api_keys: Mutex::new(HashSet::new()),
            user_calls: Mutex::new(Vec::new()),
            folder_ratings: AtomicBool::new(false),
            opaque_cover_ids: AtomicBool::new(false),
            annotations: Mutex::new(HashMap::new()),
            user_state: Mutex::new(UserState::default()),
        }
    }

    /// Accepte `key` comme apiKey (mode OpenSubsonic) : compte délégué d'un
    /// utilisateur.
    pub fn accept_api_key(&self, key: &str) {
        self.accepted_api_keys
            .lock()
            .expect("mutex keys")
            .insert(key.to_string());
    }

    /// Le compte `key` a écouté `album` `plays` fois et l'a noté `rating`
    /// (0 : pas de note) : ses listes `frequent`/`highest` s'y limitent.
    pub fn annotate(&self, key: &str, album: &str, plays: i64, rating: i64) {
        self.annotations
            .lock()
            .expect("mutex annotations")
            .entry(key.to_string())
            .or_default()
            .push((album.to_string(), plays, rating));
    }

    /// Liste `type` du compte `key`, s'il a des annotations.
    fn annotated_albums(&self, key: &str, list: &str) -> Option<Vec<Value>> {
        if !matches!(list, "frequent" | "highest") {
            return None;
        }
        let annotations = self.annotations.lock().expect("mutex annotations");
        let albums = self.albums();
        Some(
            annotations
                .get(key)?
                .iter()
                .filter(|(_, _, rating)| list == "frequent" || *rating > 0)
                .filter_map(|(id, plays, rating)| {
                    let mut album = albums.iter().find(|a| a["id"] == id.as_str())?.clone();
                    album["playCount"] = json!(plays);
                    if *rating > 0 {
                        album["userRating"] = json!(rating);
                    }
                    Some(album)
                })
                .collect(),
        )
    }

    /// Requêtes d'état utilisateur reçues, paramètres dans l'ordre.
    pub fn user_calls(&self) -> Vec<UserCall> {
        self.user_calls.lock().expect("mutex user_calls").clone()
    }

    /// Liste des endpoints appelés (nom sans `.view`), dans l'ordre.
    pub fn called_endpoints(&self) -> Vec<String> {
        self.called.lock().expect("mutex called").clone()
    }

    /// Requêtes reçues (endpoint, paramètres query), dans l'ordre.
    pub fn received(&self) -> Vec<(String, HashMap<String, String>)> {
        self.received.lock().expect("mutex received").clone()
    }

    /// Offsets demandés à `getAlbumList2`, dans l'ordre (pagination / reprise
    /// sur checkpoint, issue #9).
    pub fn album_list2_offsets(&self) -> Vec<u32> {
        self.album_list2_offsets
            .lock()
            .expect("mutex offsets")
            .clone()
    }

    /// Concurrence max observée sur `getAlbumList2` (doit rester 1 tant que
    /// le verrou un-scan-à-la fois par membre tient, issue #9).
    pub fn album_list2_max_in_flight(&self) -> usize {
        self.album_list2_max_in_flight.load(Ordering::SeqCst)
    }

    /// Réécrit les `coverArt` d'une réponse ([`StubState::opaque_cover_ids`]) :
    /// `cv-<id>`, et `cv-dir-<id>` pour les morceaux (pochette du dossier).
    fn cover_ids(&self, value: &mut Value) {
        if !self.opaque_cover_ids.load(Ordering::SeqCst) {
            return;
        }
        match value {
            Value::Object(map) => {
                let dir = if map.contains_key("isDir") {
                    "dir-"
                } else {
                    ""
                };
                if let Some(Value::String(cover)) = map.get_mut("coverArt") {
                    *cover = format!("cv-{dir}{cover}");
                }
                map.values_mut().for_each(|v| self.cover_ids(v));
            }
            Value::Array(items) => items.iter_mut().for_each(|v| self.cover_ids(v)),
            _ => {}
        }
    }

    fn record(&self, endpoint: &str) {
        self.called
            .lock()
            .expect("mutex called")
            .push(endpoint.to_string());
    }

    fn record_album_list2_offset(&self, offset: u32) {
        self.album_list2_offsets
            .lock()
            .expect("mutex offsets")
            .push(offset);
    }

    /// Catalogue généré (lazy) : `catalog_albums` albums x 10 morceaux.
    fn generated(&self) -> Option<Arc<Catalog>> {
        let n = self.catalog_albums.load(Ordering::SeqCst);
        if n == 0 {
            return None;
        }
        let mut guard = self.catalog.lock().expect("mutex catalog");
        if guard.is_none() {
            *guard = Some(Arc::new(generate_catalog(n)));
        }
        guard.clone()
    }

    /// Tous les albums servis. Si un catalogue est généré (`catalog_albums >
    /// 0`), il **remplace** la base en dur (gros membre, issue #9) ; sinon la
    /// base en dur + les ajouts - les suppressions.
    pub fn albums(&self) -> Vec<Value> {
        let generated = self.generated();
        let mut albums = if generated.is_some() {
            Vec::new()
        } else {
            all_albums()
        };
        if let Some(cat) = generated {
            albums.extend(cat.albums.iter().cloned());
        }
        for (a, _s) in self.extra_albums.lock().expect("mutex extra").iter() {
            albums.push(a.clone());
        }
        let removed = self.removed_album_ids.lock().expect("mutex removed");
        albums.retain(|a| !removed.contains(a["id"].as_str().unwrap_or("")));
        albums
    }

    /// Morceaux d'un album (dur + généré + ajouté).
    pub fn songs_of(&self, album_id: &str) -> Vec<Value> {
        if let Some(cat) = self.generated() {
            if let Some(s) = cat.songs_by_album.get(album_id) {
                return s.clone();
            }
        }
        for (a, s) in self.extra_albums.lock().expect("mutex extra").iter() {
            if a["id"].as_str() == Some(album_id) {
                return s.clone();
            }
        }
        all_songs()
            .into_iter()
            .filter(|s| s["parent"] == album_id)
            .collect()
    }

    /// Tous les morceaux servis (voir [`StubState::albums`] : le catalogue
    /// généré remplace la base en dur).
    pub fn all_songs(&self) -> Vec<Value> {
        let generated = self.generated();
        let mut songs = if generated.is_some() {
            Vec::new()
        } else {
            all_songs()
        };
        if let Some(cat) = generated {
            for s in cat.songs_by_album.values() {
                songs.extend(s.iter().cloned());
            }
        }
        for (_a, s) in self.extra_albums.lock().expect("mutex extra").iter() {
            songs.extend(s.iter().cloned());
        }
        let removed = self.removed_album_ids.lock().expect("mutex removed");
        songs.retain(|s| !removed.contains(s["parent"].as_str().unwrap_or("")));
        songs
    }

    /// Ajoute un album + `song_count` morceaux (simule un ajout côté membre,
    /// test de scan incrémental issue #9).
    pub fn add_album(&self, id: &str, name: &str, artist_id: &str, year: i64, song_count: i64) {
        let a = album(
            id,
            name,
            "Artiste Ajouté",
            artist_id,
            year,
            None,
            song_count,
        );
        let mut songs = Vec::with_capacity(song_count as usize);
        for j in 0..song_count {
            let sid = format!("so-{id}-{j}");
            let title = format!("Titre {id} {j}");
            let alb = name.to_string();
            let art = "Artiste Ajouté".to_string();
            let aid = artist_id.to_string();
            songs.push(song(SongSpec {
                id: sid.as_str(),
                parent: id,
                album: alb.as_str(),
                artist: art.as_str(),
                artist_id: aid.as_str(),
                title: title.as_str(),
                track: j + 1,
                year,
                mbid: None,
            }));
        }
        self.extra_albums
            .lock()
            .expect("mutex extra")
            .push((a, songs));
    }

    /// Supprime un album (et ses morceaux) du catalogue servi.
    pub fn remove_album(&self, id: &str) {
        self.removed_album_ids
            .lock()
            .expect("mutex removed")
            .insert(id.to_string());
    }

    /// Auth token legacy : `t == md5(password + s)`. Un Subsonic pur ne
    /// connaît pas `apiKey` : sans `u`/`s`/`t` valides → code 40.
    /// En mode OpenSubsonic, `apiKey` == mot de passe du compte de service
    /// est aussi accepté (extension `apiKeyAuthentication`).
    fn auth_ok(&self, params: &HashMap<String, String>) -> bool {
        if self.open_subsonic.load(Ordering::SeqCst) {
            if let Some(k) = params.get("apiKey") {
                let accepted = self.accepted_api_keys.lock().expect("mutex keys");
                if *k == self.password || accepted.contains(k) {
                    return true;
                }
            }
        }
        match (params.get("u"), params.get("s"), params.get("t")) {
            (Some(_u), Some(s), Some(t)) => *t == md5_hex(format!("{}{}", self.password, s)),
            _ => false,
        }
    }
}

fn envelope_ok(payload: Value) -> Response {
    let mut response = json!({ "subsonic-response": { "status": "ok", "version": "1.16.1", "type": "subsonic-stub", "serverVersion": "6.0.2-stub" } });
    if let (Some(obj), Some(extra)) = (
        response["subsonic-response"].as_object_mut(),
        payload.as_object(),
    ) {
        for (k, v) in extra {
            obj.insert(k.clone(), v.clone());
        }
    }
    Json(response).into_response()
}

/// Comme un vrai Subsonic pur face à un endpoint inconnu : enveloppe
/// `failed` code 0, HTTP 200.
fn failed(code: i64, message: &str) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "subsonic-response": {
                "status": "failed", "version": "1.16.1",
                "error": { "code": code, "message": message }
            }
        })),
    )
        .into_response()
}

/// Porte commune : params communs `v`/`c` requis, auth token requise.
/// Retourne `Some(erreur)` si la requête est refusée.
async fn gate(
    state: &StubState,
    endpoint: &str,
    params: &HashMap<String, String>,
) -> Option<Response> {
    state.record(endpoint);
    state
        .received
        .lock()
        .expect("mutex received")
        .push((endpoint.to_string(), params.clone()));
    apply_latency(state).await;
    if params.get("v").is_none() || params.get("c").is_none() {
        return Some(failed(10, "paramètre v ou c requis"));
    }
    if !state.auth_ok(params) {
        return Some(failed(40, "mauvais credentials"));
    }
    // Simulation d'erreur transitoire : les `fail_first_n` prochains appels
    // reçoivent un 504 comme un reverse proxy qui coupe à 60 s.
    if state.fail_first_n.load(Ordering::SeqCst) > 0 {
        state.fail_first_n.fetch_sub(1, Ordering::SeqCst);
        return Some(
            Response::builder()
                .status(StatusCode::GATEWAY_TIMEOUT)
                .body(axum::body::Body::from("504 Gateway Timeout (simulé)"))
                .expect("réponse 504"),
        );
    }
    None
}

/// Latence artificielle (simule un NAS lent / en plein rescan).
async fn apply_latency(state: &StubState) {
    let ms = state.latency_ms.load(Ordering::SeqCst);
    if ms > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
}

// --- Catalogue en dur (avec et sans MBID) ---

struct SongSpec<'a> {
    id: &'a str,
    parent: &'a str,
    album: &'a str,
    artist: &'a str,
    artist_id: &'a str,
    title: &'a str,
    track: i64,
    year: i64,
    mbid: Option<&'a str>,
}

fn song(spec: SongSpec) -> Value {
    let SongSpec {
        id,
        parent,
        album,
        artist,
        artist_id,
        title,
        track,
        year,
        mbid,
    } = spec;
    let album_id = parent;
    let mut s = json!({
        "id": id, "parent": parent, "isDir": false, "title": title,
        "album": album, "artist": artist, "albumId": album_id, "artistId": artist_id,
        "track": track, "year": year, "genre": "Stub", "coverArt": parent,
        "size": 4000000, "contentType": "audio/mpeg", "suffix": "mp3", "duration": 180,
        "bitRate": 320, "path": format!("{artist}/{album}/{title}.mp3"), "discNumber": 1
    });
    if let Some(m) = mbid {
        s["musicBrainzId"] = json!(m);
    }
    s
}

fn album(
    id: &str,
    name: &str,
    artist: &str,
    artist_id: &str,
    year: i64,
    mbid: Option<&str>,
    song_count: i64,
) -> Value {
    let mut a = json!({
        "id": id, "name": name, "artist": artist, "artistId": artist_id,
        "coverArt": id, "songCount": song_count, "duration": 540, "year": year, "genre": "Stub",
        "created": format!("{year}-01-01T00:00:00Z")
    });
    if let Some(m) = mbid {
        a["musicBrainzId"] = json!(m);
    }
    a
}

fn all_albums() -> Vec<Value> {
    vec![
        album(
            "al-1",
            "Album Un",
            "Artiste A",
            "ar-1",
            2020,
            Some("mbid-album-1"),
            3,
        ),
        album("al-2", "Album Deux", "Artiste B", "ar-2", 2021, None, 2),
    ]
}

fn all_songs() -> Vec<Value> {
    vec![
        song(SongSpec {
            id: "so-1",
            parent: "al-1",
            album: "Album Un",
            artist: "Artiste A",
            artist_id: "ar-1",
            title: "Love Song",
            track: 1,
            year: 2020,
            mbid: Some("mbid-song-1"),
        }),
        song(SongSpec {
            id: "so-2",
            parent: "al-1",
            album: "Album Un",
            artist: "Artiste A",
            artist_id: "ar-1",
            title: "Song Sans Mbid",
            track: 2,
            year: 2020,
            mbid: None,
        }),
        song(SongSpec {
            id: "so-3",
            parent: "al-1",
            album: "Album Un",
            artist: "Artiste A",
            artist_id: "ar-1",
            title: "Autre Titre",
            track: 3,
            year: 2020,
            mbid: None,
        }),
        song(SongSpec {
            id: "so-4",
            parent: "al-2",
            album: "Album Deux",
            artist: "Artiste B",
            artist_id: "ar-2",
            title: "Two",
            track: 1,
            year: 2021,
            mbid: None,
        }),
        song(SongSpec {
            id: "so-5",
            parent: "al-2",
            album: "Album Deux",
            artist: "Artiste B",
            artist_id: "ar-2",
            title: "Cinq",
            track: 2,
            year: 2021,
            mbid: None,
        }),
    ]
}

fn artist(id: &str, name: &str, mbid: Option<&str>, album_count: i64) -> Value {
    let mut a = json!({
        "id": id, "name": name, "coverArt": id, "albumCount": album_count
    });
    if let Some(m) = mbid {
        a["musicBrainzId"] = json!(m);
    }
    a
}

/// Génère un gros catalogue : `n_albums` albums de 10 morceaux
/// (ex. 1200 albums → 12 000 morceaux, critère > 10k de l'issue #9).
/// IDs déterministes (`al-gen-{i}`, `so-gen-{i}-{j}`), MBID sur ~1/3 des albums.
fn generate_catalog(n_albums: usize) -> Catalog {
    let mut albums = Vec::with_capacity(n_albums);
    let mut songs_by_album = HashMap::with_capacity(n_albums);
    for i in 0..n_albums {
        let aid = format!("al-gen-{i}");
        let name = format!("Album Gen {i}");
        let artist_idx = i / 10;
        let artist_name = format!("Artiste Gen {artist_idx}");
        let artist_id = format!("ar-gen-{artist_idx}");
        let year = 2000 + (i % 25) as i64;
        let mbid = if i % 3 == 0 {
            Some(format!("mbid-album-gen-{i}"))
        } else {
            None
        };
        albums.push(album(
            &aid,
            &name,
            &artist_name,
            &artist_id,
            year,
            mbid.as_deref(),
            10,
        ));
        let mut songs = Vec::with_capacity(10);
        for j in 0..10i64 {
            let sid = format!("so-gen-{i}-{j}");
            let title = format!("Titre {i}-{j}");
            let mbid = if j == 0 && i % 3 == 0 {
                Some(format!("mbid-song-gen-{i}"))
            } else {
                None
            };
            songs.push(song(SongSpec {
                id: sid.as_str(),
                parent: aid.as_str(),
                album: name.as_str(),
                artist: artist_name.as_str(),
                artist_id: artist_id.as_str(),
                title: title.as_str(),
                track: j + 1,
                year,
                mbid: mbid.as_deref(),
            }));
        }
        songs_by_album.insert(aid, songs);
    }
    Catalog {
        albums,
        songs_by_album,
    }
}

// --- Handlers ---

async fn ping(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    state.record("ping");
    if state.fail_ping.load(Ordering::SeqCst) {
        return failed(0, "panne simulée");
    }
    if let Some(e) = gate(&state, "ping", &params).await {
        return e;
    }
    envelope_ok(json!({}))
}

async fn get_artists(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getArtists", &params).await {
        return e;
    }
    let mut index = vec![
        json!({ "name": "A", "artist": [artist("ar-1", "Artiste A", Some("mbid-artiste-a"), 1)] }),
        json!({ "name": "B", "artist": [artist("ar-2", "Artiste B", None, 1)] }),
    ];
    // Artistes des albums ajoutés dynamiquement (`add_album`) : comme un
    // vrai serveur, getArtists reflète le contenu des albums servis.
    let mut vus: HashSet<String> = ["ar-1".to_string(), "ar-2".to_string()]
        .into_iter()
        .collect();
    for (a, _s) in state.extra_albums.lock().expect("mutex extra").iter() {
        if let (Some(aid), Some(aname)) = (a["artistId"].as_str(), a["artist"].as_str()) {
            if vus.insert(aid.to_string()) {
                let lettre = aname
                    .chars()
                    .next()
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "?".to_string());
                match index.iter_mut().find(|g| g["name"] == lettre) {
                    Some(g) => g["artist"]
                        .as_array_mut()
                        .expect("groupe artist")
                        .push(artist(aid, aname, None, 1)),
                    None => index.push(json!({
                        "name": lettre,
                        "artist": [artist(aid, aname, None, 1)]
                    })),
                }
            }
        }
    }
    let mut artists = json!({
        "artists": {
            "ignoredArticles": "The",
            "index": index
        }
    });
    state.cover_ids(&mut artists);
    envelope_ok(artists)
}

async fn get_artist(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getArtist", &params).await {
        return e;
    }
    let id = params.get("id").cloned().unwrap_or_default();
    let albums: Vec<Value> = state
        .albums()
        .into_iter()
        .filter(|a| a["artistId"].as_str() == Some(id.as_str()))
        .collect();
    let name = match id.as_str() {
        "ar-1" => "Artiste A",
        "ar-2" => "Artiste B",
        id if id.starts_with("ar-gen-") => "Artiste Gen",
        _ => return failed(70, "artiste introuvable"),
    };
    let mut detail = artist(&id, name, None, albums.len() as i64);
    detail["album"] = json!(albums);
    envelope_ok(json!({ "artist": detail }))
}

async fn get_album(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getAlbum", &params).await {
        return e;
    }
    let id = params.get("id").cloned().unwrap_or_default();
    let mut songs = state.songs_of(&id);
    if state.folder_parents.load(Ordering::SeqCst) {
        for song in &mut songs {
            song["parent"] = json!("dir-1");
        }
    }
    let Some(mut base) = state.albums().into_iter().find(|a| a["id"] == id) else {
        return failed(70, "album introuvable");
    };
    base["song"] = json!(songs);
    state.cover_ids(&mut base);
    envelope_ok(json!({ "album": base }))
}

fn paginate(params: &HashMap<String, String>, total: usize) -> (usize, usize) {
    let size: usize = params
        .get("size")
        .and_then(|v| v.parse().ok())
        .unwrap_or(10)
        .max(1);
    let offset: usize = params
        .get("offset")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    (offset.min(total), (offset + size).min(total))
}

async fn get_album_list2(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getAlbumList2", &params).await {
        return e;
    }
    let list = params.get("type").map_or("", String::as_str);
    if list == "highest" && state.folder_ratings.load(Ordering::SeqCst) {
        return failed(0, "Invalid list type: highest");
    }
    let offset: u32 = params
        .get("offset")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    state.record_album_list2_offset(offset);
    // Suivi de concurrence (verrou un-scan-à-la-fois par membre, issue #9).
    let cur = state.album_list2_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
    state
        .album_list2_max_in_flight
        .fetch_max(cur, Ordering::SeqCst);
    // Hang simulé : à partir de cet offset, la page ne répond pas (membre
    // qui coupe en plein scan — test de reprise sur checkpoint, issue #9).
    let hang_from = state.hang_album_list2_from_offset.load(Ordering::SeqCst);
    if hang_from != u32::MAX && offset >= hang_from {
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
    let key = params.get("apiKey").map_or("", String::as_str);
    let albums = state
        .annotated_albums(key, list)
        .unwrap_or_else(|| state.albums());
    let (from, to) = paginate(&params, albums.len());
    let mut page = json!({ "albumList2": { "album": albums[from..to] } });
    state.cover_ids(&mut page);
    let resp = envelope_ok(page);
    state.album_list2_in_flight.fetch_sub(1, Ordering::SeqCst);
    resp
}

async fn get_album_list(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getAlbumList", &params).await {
        return e;
    }
    let key = params.get("apiKey").map_or("", String::as_str);
    let list = params.get("type").map_or("", String::as_str);
    let mut albums = state
        .annotated_albums(key, list)
        .unwrap_or_else(|| state.albums());
    if state.folder_ratings.load(Ordering::SeqCst) {
        for album in &mut albums {
            album["id"] = json!(format!("dir-{}", album["id"].as_str().unwrap_or_default()));
            album["title"] = album["name"].take();
        }
    }
    let (from, to) = paginate(&params, albums.len());
    envelope_ok(json!({ "albumList": { "album": albums[from..to] } }))
}

async fn search3(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "search3", &params).await {
        return e;
    }
    let query = params
        .get("query")
        .cloned()
        .unwrap_or_default()
        .to_lowercase();
    let songs: Vec<Value> = state
        .all_songs()
        .into_iter()
        .filter(|s| {
            query.is_empty()
                || s["title"]
                    .as_str()
                    .is_some_and(|t| t.to_lowercase().contains(&query))
                || s["album"]
                    .as_str()
                    .is_some_and(|t| t.to_lowercase().contains(&query))
                || s["artist"]
                    .as_str()
                    .is_some_and(|t| t.to_lowercase().contains(&query))
        })
        .collect();
    let albums: Vec<Value> = state
        .albums()
        .into_iter()
        .filter(|a| {
            query.is_empty()
                || a["name"]
                    .as_str()
                    .is_some_and(|t| t.to_lowercase().contains(&query))
        })
        .collect();
    let artists: Vec<Value> = vec![
        artist("ar-1", "Artiste A", Some("mbid-artiste-a"), 1),
        artist("ar-2", "Artiste B", None, 1),
    ]
    .into_iter()
    .filter(|a| {
        query.is_empty()
            || a["name"]
                .as_str()
                .is_some_and(|t| t.to_lowercase().contains(&query))
    })
    .collect();
    envelope_ok(json!({ "searchResult3": { "artist": artists, "album": albums, "song": songs } }))
}

async fn stream(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Some(e) = gate(&state, "stream", &params).await {
        return e;
    }
    let id = params.get("id").cloned().unwrap_or_default();
    let range = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    stream_impl(&state, id, range.as_deref())
}

async fn stream_by_id(
    State(state): State<Arc<StubState>>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Some(e) = gate(&state, "stream", &params).await {
        return e;
    }
    let range = headers
        .get(axum::http::header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    stream_impl(&state, id, range.as_deref())
}

fn stream_impl(state: &StubState, id: String, range: Option<&str>) -> Response {
    if id.is_empty() || (id != VIDEO_ID && !state.all_songs().iter().any(|s| s["id"] == id)) {
        return failed(70, "morceau introuvable");
    }
    let body = format!("SUBSONIC-STUB-AUDIO-{id}").into_bytes();
    let total = body.len();
    // Range: bytes=a-b → 206 Partial Content (comme un vrai serveur Subsonic).
    if let Some(r) = range.and_then(|r| r.strip_prefix("bytes=")) {
        if let Some((a, b)) = r.split_once('-') {
            if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                let b = b.min(total.saturating_sub(1));
                let chunk = &body[a.min(total)..=b];
                return Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header("content-type", "audio/mpeg")
                    .header("content-range", format!("bytes {a}-{b}/{total}"))
                    .header("content-length", chunk.len())
                    .body(axum::body::Body::from(chunk.to_vec()))
                    .expect("réponse 206");
            }
        }
    }
    let delay = state.body_delay_ms.load(Ordering::SeqCst);
    let body = if delay == 0 {
        axum::body::Body::from(body)
    } else {
        // En-têtes immédiats, corps en retard : un flux plus long que le
        // délai des requêtes ordinaires.
        axum::body::Body::from_stream(futures_util::stream::once(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            Ok::<_, std::io::Error>(body)
        }))
    };
    Response::builder()
        .header("content-type", "audio/mpeg")
        .body(body)
        .expect("réponse stub construite")
}

/// Id de la vidéo du stub.
pub const VIDEO_ID: &str = "vid-1";

async fn videos(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getVideos", &params).await {
        return e;
    }
    envelope_ok(json!({ "videos": { "video": [{
        "id": VIDEO_ID, "parent": "dir-1", "coverArt": VIDEO_ID, "title": "Film",
        "isDir": false, "isVideo": true, "suffix": "mkv", "path": "Films/Film.mkv"
    }] } }))
}

async fn video_info(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getVideoInfo", &params).await {
        return e;
    }
    envelope_ok(json!({ "videoInfo": {
        "id": params.get("id"), "captions": [{ "id": "0", "name": "Film.srt" }]
    } }))
}

async fn captions(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getCaptions", &params).await {
        return e;
    }
    Response::builder()
        .header("content-type", "text/vtt")
        .body(axum::body::Body::from("WEBVTT\n"))
        .expect("réponse stub construite")
}

async fn cover_art(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    cover_art_impl(state, params).await
}

async fn cover_art_by_id(
    State(state): State<Arc<StubState>>,
    Path(id): Path<String>,
    Query(mut params): Query<HashMap<String, String>>,
) -> Response {
    params.entry("id".to_string()).or_insert(id);
    cover_art_impl(state, params).await
}

async fn cover_art_impl(state: Arc<StubState>, params: HashMap<String, String>) -> Response {
    if let Some(e) = gate(&state, "getCoverArt", &params).await {
        return e;
    }
    let mut id = params.get("id").cloned().unwrap_or_default();
    if state.opaque_cover_ids.load(Ordering::SeqCst) {
        let Some(cover) = id.strip_prefix("cv-") else {
            return failed(70, "pas de cover");
        };
        id = cover.strip_prefix("dir-").unwrap_or(cover).to_string();
    }
    let known = state.albums().iter().any(|a| a["id"] == id)
        || state.all_songs().iter().any(|s| s["id"] == id)
        || id == "ar-1"
        || id == "ar-2"
        || id == VIDEO_ID;
    if !known {
        return failed(70, "pas de cover");
    }
    // PNG 1x1 transparent fixe.
    const PNG_1PX: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    Response::builder()
        .header("content-type", "image/png")
        .body(axum::body::Body::from(PNG_1PX))
        .expect("réponse stub construite")
}

/// `getLyrics` (endpoint Subsonic **historique**, noyau 1.13+ : paramètres
/// `artist`/`title`, aucune extension requise — spec OpenSubsonic, issue
/// #71 / D10) : servi par tout stub, pur compris.
async fn get_lyrics(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Some(e) = gate(&state, "getLyrics", &params).await {
        return e;
    }
    let artist = params.get("artist").cloned().unwrap_or_default();
    let title = params.get("title").cloned().unwrap_or_default();
    let Some(song) = state
        .all_songs()
        .into_iter()
        .find(|s| s["artist"] == artist && s["title"] == title)
    else {
        return failed(70, "morceau introuvable");
    };
    envelope_ok(json!({
        "lyrics": {
            "artist": song["artist"],
            "title": song["title"],
            "value": "paroles de test du stub"
        }
    }))
}

/// `getLyricsBySongId` (extension OpenSubsonic `songLyrics`, issue #71 /
/// D10) : servie uniquement en mode OpenSubsonic ; en mode Subsonic pur,
/// erreur code 0 comme tout endpoint inconnu.
async fn get_lyrics_by_song_id(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    state.record("getLyricsBySongId");
    if !state.open_subsonic.load(Ordering::SeqCst) {
        return failed(
            0,
            "endpoint inconnu du stub Subsonic pur: getLyricsBySongId",
        );
    }
    if let Some(e) = gate(&state, "getLyricsBySongId", &params).await {
        return e;
    }
    let id = params.get("id").cloned().unwrap_or_default();
    let Some(song) = state.all_songs().into_iter().find(|s| s["id"] == id) else {
        return failed(70, "morceau introuvable");
    };
    envelope_ok(json!({
        "lyricsList": {
            "structuredLyrics": [{
                "displayArtist": song["artist"],
                "displayTitle": song["title"],
                "lang": "fra",
                "synced": false,
                "line": [{ "value": "paroles de test du stub" }]
            }]
        }
    }))
}

/// `getArtistInfo2?id=` (endpoint **noyau Subsonic 1.13+** : biographie et
/// artistes similaires — données du membre, pas synthétisables par le
/// Hub ; servi par tout stub, pur compris, comme `getLyrics`).
async fn get_artist_info2(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    state.record("getArtistInfo2");
    if let Some(e) = gate(&state, "getArtistInfo2", &params).await {
        return e;
    }
    let id = params.get("id").cloned().unwrap_or_default();
    let name = match id.as_str() {
        "ar-1" => "Artiste A",
        "ar-2" => "Artiste B",
        id if id.starts_with("ar-gen-") => "Artiste Gen",
        _ => return failed(70, "artiste introuvable"),
    };
    let mut info = json!({
        "biography": format!("Bio de {name} (stub)"),
        "lastFmUrl": format!("https://www.last.fm/music/{name}"),
        "similarArtist": [artist("ar-2", "Artiste B", None, 1)],
    });
    if id == "ar-1" {
        info["musicBrainzId"] = json!("mbid-artiste-a");
    }
    envelope_ok(json!({ "artistInfo2": info }))
}

/// `getTopSongs?artist=<nom>&count=` (endpoint **noyau Subsonic 1.13+** :
/// paramètre = nom d'artiste, pas un id ; servi par tout stub, pur compris).
async fn get_top_songs(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    state.record("getTopSongs");
    if let Some(e) = gate(&state, "getTopSongs", &params).await {
        return e;
    }
    let artist_name = params.get("artist").cloned().unwrap_or_default();
    let count = params
        .get("count")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(10);
    let songs: Vec<Value> = state
        .all_songs()
        .into_iter()
        .filter(|s| s["artist"] == artist_name)
        .take(count)
        .collect();
    envelope_ok(json!({ "topSongs": { "song": songs } }))
}

/// `getOpenSubsonicExtensions` : en mode OpenSubsonic, annonce une liste
/// d'extensions (avec `apiKeyAuthentication`, `lyrics`, `transcoding`) ;
/// en mode Subsonic pur, se comporte comme `unknown` (erreur code 0).
async fn get_open_subsonic_extensions(
    State(state): State<Arc<StubState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    state.record("getOpenSubsonicExtensions");
    if !state.open_subsonic.load(Ordering::SeqCst) {
        return failed(
            0,
            "endpoint inconnu du stub Subsonic pur: getOpenSubsonicExtensions",
        );
    }
    if let Some(e) = gate(&state, "getOpenSubsonicExtensions", &params).await {
        return e;
    }
    envelope_ok(json!({
        "openSubsonicExtensions": [
            { "name": "apiKeyAuthentication", "versions": [1] },
            { "name": "formPost", "versions": [1] },
            { "name": "songLyrics", "versions": [1, 2] },
            { "name": "transcoding", "versions": [1] }
        ]
    }))
}

/// Tout endpoint OpenSubsonic (et tout inconnu) : un Subsonic pur répond
/// `failed` code 0 — aucune extension n'est annoncée.
async fn unknown(
    State(state): State<Arc<StubState>>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> Response {
    let endpoint = uri
        .path()
        .trim_start_matches("/rest/")
        .trim_end_matches(".view")
        .to_string();
    state.record(&endpoint);
    failed(
        0,
        &format!("endpoint inconnu du stub Subsonic pur: {endpoint}"),
    )
}

/// Router du stub. En mode Subsonic pur, `getOpenSubsonicExtensions` répond
/// erreur code 0 (pas d'extensions annoncées) ; tout endpoint inconnu
/// tombe dans `unknown` → erreur code 0.
pub fn router(state: Arc<StubState>) -> Router {
    Router::new()
        .route("/rest/ping", get(ping))
        .route("/rest/ping.view", get(ping))
        .route(
            "/rest/getOpenSubsonicExtensions",
            get(get_open_subsonic_extensions),
        )
        .route(
            "/rest/getOpenSubsonicExtensions.view",
            get(get_open_subsonic_extensions),
        )
        .route("/rest/getArtists", get(get_artists))
        .route("/rest/getArtists.view", get(get_artists))
        .route("/rest/getArtist", get(get_artist))
        .route("/rest/getArtist.view", get(get_artist))
        .route("/rest/getAlbum", get(get_album))
        .route("/rest/getAlbum.view", get(get_album))
        .route("/rest/getAlbumList", get(get_album_list))
        .route("/rest/getAlbumList.view", get(get_album_list))
        .route("/rest/getAlbumList2", get(get_album_list2))
        .route("/rest/getAlbumList2.view", get(get_album_list2))
        .route("/rest/search3", get(search3))
        .route("/rest/search3.view", get(search3))
        .route("/rest/stream", get(stream))
        .route("/rest/stream/{id}", get(stream_by_id))
        .route("/rest/download/{id}", get(stream_by_id))
        .route("/rest/getVideos.view", get(videos))
        .route("/rest/getVideoInfo.view", get(video_info))
        .route("/rest/getCaptions.view", get(captions))
        .route("/rest/getCoverArt", get(cover_art))
        .route("/rest/getCoverArt/{id}", get(cover_art_by_id))
        .route("/rest/getLyrics", get(get_lyrics))
        .route("/rest/getLyrics.view", get(get_lyrics))
        .route("/rest/getLyricsBySongId", get(get_lyrics_by_song_id))
        .route("/rest/getLyricsBySongId.view", get(get_lyrics_by_song_id))
        .route("/rest/getArtistInfo2", get(get_artist_info2))
        .route("/rest/getArtistInfo2.view", get(get_artist_info2))
        .route("/rest/getTopSongs", get(get_top_songs))
        .route("/rest/getTopSongs.view", get(get_top_songs))
        .merge(user_routes())
        .fallback(unknown)
        .with_state(state)
}

/// Endpoints d'état utilisateur simulés (ADR 0005).
const USER_ENDPOINTS: &[&str] = &[
    "scrobble",
    "getNowPlaying",
    "star",
    "unstar",
    "setRating",
    "getStarred",
    "getStarred2",
    "getPlaylists",
    "getPlaylist",
    "createPlaylist",
    "updatePlaylist",
    "deletePlaylist",
    "savePlayQueue",
    "getPlayQueue",
    "createBookmark",
    "getBookmarks",
    "deleteBookmark",
];

/// Clés des favoris : paramètre de `star` → clé de `starred2`.
const STAR_KEYS: [(&str, &str); 3] = [("id", "song"), ("albumId", "album"), ("artistId", "artist")];

fn user_routes() -> Router<Arc<StubState>> {
    let mut r = Router::new();
    for ep in USER_ENDPOINTS {
        r = r
            .route(&format!("/rest/{ep}"), get(user_call))
            .route(&format!("/rest/{ep}.view"), get(user_call));
    }
    r
}

/// Entrée de morceau minimale d'une réponse d'état utilisateur.
fn user_entry(id: &str) -> Value {
    json!({ "id": id, "parent": "al-1", "isDir": false, "title": id })
}

/// Endpoint d'état utilisateur : enregistré dans `user_calls`, puis appliqué
/// à l'état simulé.
async fn user_call(
    State(state): State<Arc<StubState>>,
    OriginalUri(uri): OriginalUri,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Response {
    let endpoint = uri
        .path()
        .trim_start_matches("/rest/")
        .trim_end_matches(".view")
        .to_string();
    let params: HashMap<String, String> = pairs.iter().cloned().collect();
    if let Some(e) = gate(&state, &endpoint, &params).await {
        return e;
    }
    state
        .user_calls
        .lock()
        .expect("mutex user_calls")
        .push((endpoint.clone(), pairs.clone()));
    let values = |key: &str| -> Vec<String> {
        pairs
            .iter()
            .filter(|(k, _)| k == key)
            .map(|(_, v)| v.clone())
            .collect()
    };
    let mut us = state.user_state.lock().expect("mutex user_state");
    match endpoint.as_str() {
        "scrobble" => {
            if params.get("submission").map(String::as_str) == Some("false") {
                us.now_playing = values("id");
            }
            envelope_ok(json!({}))
        }
        "star" | "unstar" => {
            for (param, _) in STAR_KEYS {
                for id in values(param) {
                    let fav = (param.to_string(), id);
                    us.starred.retain(|s| *s != fav);
                    if endpoint == "star" {
                        us.starred.push(fav);
                    }
                }
            }
            envelope_ok(json!({}))
        }
        "setRating" => envelope_ok(json!({})),
        "getStarred" | "getStarred2" => {
            let mut starred2 = json!({});
            for (param, key) in STAR_KEYS {
                starred2[key] = us
                    .starred
                    .iter()
                    .filter(|(p, _)| p == param)
                    .map(|(_, id)| user_entry(id))
                    .collect();
            }
            let name = if endpoint.ends_with('2') {
                "starred2"
            } else {
                "starred"
            };
            envelope_ok(json!({ name: starred2 }))
        }
        "getPlaylists" => envelope_ok(json!({
            "playlists": { "playlist": us.playlists.iter().map(|p| playlist_json(p, false)).collect::<Vec<_>>() }
        })),
        "getPlaylist" => match params.get("id").and_then(|id| us.playlist_mut(id)) {
            Some(p) => envelope_ok(json!({ "playlist": playlist_json(p, true) })),
            None => failed(70, "playlist introuvable"),
        },
        "createPlaylist" => {
            let songs = values("songId");
            let id = match params.get("playlistId") {
                Some(id) => id.clone(),
                None => {
                    us.next_playlist += 1;
                    let id = format!("pl-{}", us.next_playlist);
                    let name = params.get("name").cloned().unwrap_or_default();
                    us.playlists.push((id.clone(), name, Vec::new()));
                    id
                }
            };
            match us.playlist_mut(&id) {
                Some(p) => {
                    p.2 = songs;
                    envelope_ok(json!({ "playlist": playlist_json(p, true) }))
                }
                None => failed(70, "playlist introuvable"),
            }
        }
        "updatePlaylist" => {
            let id = params.get("playlistId").cloned().unwrap_or_default();
            let Some(p) = us.playlist_mut(&id) else {
                return failed(70, "playlist introuvable");
            };
            if let Some(name) = params.get("name") {
                p.1 = name.clone();
            }
            let mut remove: Vec<usize> = values("songIndexToRemove")
                .iter()
                .filter_map(|i| i.parse().ok())
                .collect();
            remove.sort_unstable_by(|a, b| b.cmp(a));
            for i in remove {
                if i < p.2.len() {
                    p.2.remove(i);
                }
            }
            p.2.extend(values("songIdToAdd"));
            envelope_ok(json!({}))
        }
        "deletePlaylist" => {
            let id = params.get("id").cloned().unwrap_or_default();
            us.playlists.retain(|p| p.0 != id);
            envelope_ok(json!({}))
        }
        "savePlayQueue" => {
            us.play_queue = Some((
                values("id"),
                params.get("current").cloned(),
                params.get("position").cloned(),
            ));
            envelope_ok(json!({}))
        }
        "getPlayQueue" => match &us.play_queue {
            Some((ids, current, position)) => envelope_ok(json!({ "playQueue": {
                "entry": ids.iter().map(|id| user_entry(id)).collect::<Vec<_>>(),
                "current": current,
                "position": position.as_deref().and_then(|p| p.parse::<i64>().ok()),
                "username": "stub",
            }})),
            None => envelope_ok(json!({})),
        },
        "createBookmark" | "deleteBookmark" => {
            let id = params.get("id").cloned().unwrap_or_default();
            us.bookmarks.retain(|b| b.0 != id);
            if endpoint == "createBookmark" {
                let position = params.get("position").cloned().unwrap_or_default();
                us.bookmarks.push((id, position));
            }
            envelope_ok(json!({}))
        }
        "getBookmarks" => envelope_ok(json!({ "bookmarks": {
            "bookmark": us.bookmarks.iter().map(|(id, position)| json!({
                "position": position.parse::<i64>().unwrap_or(0),
                "username": "stub",
                "entry": user_entry(id),
            })).collect::<Vec<_>>()
        }})),
        "getNowPlaying" => envelope_ok(json!({
            "nowPlaying": { "entry": us.now_playing.iter().map(|id| user_entry(id)).collect::<Vec<_>>() }
        })),
        _ => failed(0, &format!("endpoint d'état inconnu du stub : {endpoint}")),
    }
}

/// Lance le stub en mode Subsonic pur (aucune extension OpenSubsonic).
pub async fn spawn(addr: SocketAddr, password: &str) -> (String, Arc<StubState>) {
    spawn_with(addr, password, false).await
}

/// Lance le stub sur `addr` (ex. `127.0.0.1:0`) et retourne son URL de base
/// + l'état partagé (pour inspecter les endpoints appelés).
///
/// `open_subsonic` : `true` = le stub annonce des extensions OpenSubsonic et
/// accepte l'auth `apiKey` (issue #6, B2) ; `false` = Subsonic pur.
pub async fn spawn_with(
    addr: SocketAddr,
    password: &str,
    open_subsonic: bool,
) -> (String, Arc<StubState>) {
    spawn_with_catalog(addr, password, open_subsonic, 0).await
}

/// Comme [`spawn_with`], avec un **catalogue généré** de `catalog_albums`
/// albums x 10 morceaux (0 = catalogue en dur de 2 albums / 5 morceaux).
/// Ex. `catalog_albums = 1200` → 12 000 morceaux (critère > 10k, issue #9).
pub async fn spawn_with_catalog(
    addr: SocketAddr,
    password: &str,
    open_subsonic: bool,
    catalog_albums: usize,
) -> (String, Arc<StubState>) {
    let state = Arc::new(StubState::with_catalog_albums(password, catalog_albums));
    state.open_subsonic.store(open_subsonic, Ordering::SeqCst);
    let app = router(state.clone());
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("bind du stub");
    let local = listener.local_addr().expect("addr locale");
    tokio::spawn(async move {
        axum::serve(listener, app).await.expect("serve du stub");
    });
    (format!("http://{local}"), state)
}
