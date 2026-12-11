//! Modèles typés de l'API OpenSubsonic 1.16.1 (champs de la spec uniquement,
//! optionnels quand la spec les rend optionnels).

use serde::{Deserialize, Serialize};

/// `ping` : l'enveloppe porte `serverVersion` / `openSubsonic` au même niveau
/// que `status`/`version` ; le désérialiseur d'enveloppe les transfère ici.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Ping {
    #[serde(rename = "serverVersion", default)]
    pub server_version: Option<String>,
    #[serde(rename = "openSubsonic", default)]
    pub open_subsonic: bool,
}

/// `getArtists` → `artists`.
#[derive(Debug, Clone, Deserialize)]
pub struct Artists {
    #[serde(rename = "ignoredArticles", default)]
    pub ignored_articles: String,
    #[serde(default)]
    pub index: Vec<ArtistIndex>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ArtistIndex {
    pub name: String,
    #[serde(default)]
    pub artist: Vec<Artist>,
}

/// Artiste (`ArtistID3`).
#[derive(Debug, Clone, Deserialize)]
pub struct Artist {
    pub id: String,
    pub name: String,
    #[serde(rename = "coverArt")]
    pub cover_art: Option<String>,
    #[serde(rename = "albumCount")]
    pub album_count: Option<i64>,
    #[serde(rename = "musicBrainzId")]
    pub music_brainz_id: Option<String>,
    #[serde(rename = "starred")]
    pub starred: Option<String>,
}

/// Critères de `getAlbumList2` (paramètre `type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlbumListType {
    Random,
    Newest,
    Highest,
    Frequent,
    Recent,
    Starred,
    AlphabeticalByName,
    AlphabeticalByArtist,
    ByGenre,
    ByYear,
}

impl AlbumListType {
    pub fn as_str(&self) -> &'static str {
        match self {
            AlbumListType::Random => "random",
            AlbumListType::Newest => "newest",
            AlbumListType::Highest => "highest",
            AlbumListType::Frequent => "frequent",
            AlbumListType::Recent => "recent",
            AlbumListType::Starred => "starred",
            AlbumListType::AlphabeticalByName => "alphabeticalByName",
            AlbumListType::AlphabeticalByArtist => "alphabeticalByArtist",
            AlbumListType::ByGenre => "byGenre",
            AlbumListType::ByYear => "byYear",
        }
    }
}

/// `getAlbumList2` → `albumList2` = `{"album": [...]}` (objet, pas liste directe).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AlbumList2 {
    #[serde(rename = "album", default)]
    pub albums: Vec<Album>,
}

/// Album (`AlbumID3`).
#[derive(Debug, Clone, Deserialize)]
pub struct Album {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(rename = "artistId")]
    pub artist_id: Option<String>,
    #[serde(rename = "coverArt")]
    pub cover_art: Option<String>,
    #[serde(rename = "songCount")]
    pub song_count: Option<i64>,
    #[serde(default)]
    pub duration: Option<i64>,
    #[serde(default)]
    pub year: Option<i64>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(rename = "musicBrainzId")]
    pub music_brainz_id: Option<String>,
    #[serde(default)]
    pub starred: Option<String>,
}

/// `getArtist` → `artist` : artiste + ses albums (`AlbumID3`).
#[derive(Debug, Clone, Deserialize)]
pub struct ArtistDetail {
    pub id: String,
    pub name: String,
    #[serde(rename = "coverArt")]
    pub cover_art: Option<String>,
    #[serde(rename = "albumCount")]
    pub album_count: Option<i64>,
    #[serde(rename = "musicBrainzId")]
    pub music_brainz_id: Option<String>,
    #[serde(default)]
    pub album: Vec<Album>,
}

/// `getAlbum` → `album` : album + ses morceaux (`Child`).
#[derive(Debug, Clone, Deserialize)]
pub struct AlbumDetail {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(rename = "artistId")]
    pub artist_id: Option<String>,
    #[serde(rename = "coverArt")]
    pub cover_art: Option<String>,
    #[serde(rename = "songCount")]
    pub song_count: Option<i64>,
    #[serde(default)]
    pub duration: Option<i64>,
    #[serde(default)]
    pub year: Option<i64>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(rename = "musicBrainzId")]
    pub music_brainz_id: Option<String>,
    #[serde(default)]
    pub song: Vec<Child>,
}

/// `search3` → `searchResult3`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SearchResult3 {
    #[serde(default)]
    pub artist: Vec<Artist>,
    #[serde(default)]
    pub album: Vec<Album>,
    #[serde(default)]
    pub song: Vec<Child>,
}

/// Morceau (`Child` / `Song`).
#[derive(Debug, Clone, Deserialize)]
pub struct Child {
    pub id: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(rename = "isDir", default)]
    pub is_dir: bool,
    pub title: String,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(rename = "albumId")]
    pub album_id: Option<String>,
    #[serde(rename = "artistId")]
    pub artist_id: Option<String>,
    #[serde(default)]
    pub track: Option<i64>,
    #[serde(default)]
    pub year: Option<i64>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(rename = "coverArt")]
    pub cover_art: Option<String>,
    #[serde(default)]
    pub size: Option<i64>,
    #[serde(rename = "contentType")]
    pub content_type: Option<String>,
    #[serde(default)]
    pub suffix: Option<String>,
    #[serde(default)]
    pub duration: Option<i64>,
    #[serde(rename = "bitRate")]
    pub bit_rate: Option<i64>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(rename = "musicBrainzId")]
    pub music_brainz_id: Option<String>,
    #[serde(rename = "discNumber")]
    pub disc_number: Option<i64>,
}

/// Extension OpenSubsonic annoncée (`getOpenSubsonicExtensions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenSubsonicExtension {
    pub name: String,
    #[serde(default)]
    pub versions: Vec<i64>,
}
