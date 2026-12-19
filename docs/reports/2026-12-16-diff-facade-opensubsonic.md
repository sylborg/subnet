# Diff facade du Hub ↔ spec OpenSubsonic — endpoints non exposés (v1)

État des lieux au **2026-12-19** (branche `agent/dev/compat-subsonic-xml`, jusqu'au commit `912bd4b` « feat(playlists): lecture des playlists de tout le cluster »).
Référencé depuis `docs/api/opensubsonic.openapi.yaml` (info.description).

## Méthode et sources

- **Facade** : routes réellement servies par le Hub — `src/facade/router.rs:45-118`
  (routes explicites) et `src/facade/router.rs:1064-1151` (`HOME_ENDPOINTS` +
  `home_routes`, endpoints d'état utilisateur forwardés à la bibliothèque de
  rattachement, ADR 0005).
- **Spec de référence** : OpenSubsonic — <https://opensubsonic.netlify.app/docs/endpoints/>
  et schéma OpenAPI officiel <https://opensubsonic.netlify.app/docs/openapi/>.
- Le document `docs/api/opensubsonic.openapi.yaml` documente en détail chaque
  endpoint **exposé ou consommé** ; ce rapport liste le **complément** (ce que
  la spec prévoit et que le Hub ne sert pas en v1).

## Endpoints de la spec **non exposés** par la facade en v1

### Système
| Endpoint | Remarque |
|---|---|
| `tokenInfo` | Extension OpenSubsonic (infos sur une clé API) — non servi. |

### Navigation / métadonnées
| Endpoint | Remarque |
|---|---|
| `getSong` | Détail d'un morceau hors album — non servi (le détail passe par `getAlbum`/`getMusicDirectory`). |
| `getVideos`, `getVideoInfo` | Vidéo hors scope v1. |
| `getArtistInfo` | Forme legacy ; seule `getArtistInfo2` est servie. |
| `getAlbumInfo`, `getAlbumInfo2` | Métadonnées d'album externes — non federées en v1. |
| `getSimilarSongs`, `getSimilarSongs2` | Artistes similaires — non federés en v1. |

### Listes
| Endpoint | Remarque |
|---|---|
| `getSongsByGenre` | Le genre n'est pas indexé en v1 (`getGenres` répond une liste vide). |
| `getStarred` | Forme legacy ; seule `getStarred2` est servie (bibliothèque de rattachement). |

### Recherche
| Endpoint | Remarque |
|---|---|
| `search` | Forme legacy ; `search2` et `search3` sont servis. |

### Retrieval média
| Endpoint | Remarque |
|---|---|
| `hls` | Extension OpenSubsonic (HLS) — non servi en v1 (relais `stream`/`download` uniquement). |
| `getCaptions` | Sous-titres vidéo — hors scope. |
| `getAvatar` | Extension OpenSubsonic — non servi. |

### Partage, podcast, jukebox, radio, chat
| Endpoint | Remarque |
|---|---|
| `getShares`, `createShare`, `updateShare`, `deleteShare` | Partage public hors scope v1 (invariant : pas de retransmission de credentials finaux). |
| `getPodcasts`, `getNewestPodcasts`, `refreshPodcasts`, `createPodcastChannel`, `deletePodcastChannel`, `deletePodcastEpisode`, `downloadPodcastEpisode` | Podcasts hors scope v1. |
| `jukeboxControl` | Jukebox hors scope v1 (`jukeboxRole: false` dans `getUser`). |
| `getInternetRadioStations`, `createInternetRadioStation`, `updateInternetRadioStation`, `deleteInternetRadioStation` | Radio Internet hors scope v1. |
| `getChatMessages`, `addChatMessage` | Chat hors scope v1. |

### Gestion utilisateurs
| Endpoint | Remarque |
|---|---|
| `getUsers`, `createUser`, `updateUser`, `deleteUser`, `changePassword` | Administration des comptes hors scope v1 (`adminRole: false` ; un utilisateur ne lit que son propre compte via `getUser`). |

### File de lecture (extension indexBasedQueue)
| Endpoint | Remarque |
|---|---|
| `savePlayQueueByIndex`, `getPlayQueueByIndex` | Extension OpenSubsonic — non servie ; `savePlayQueue`/`getPlayQueue` (par ids) sont servis. |

### Scan
| Endpoint | Remarque |
|---|---|
| `startScan` | Extension OpenSubsonic — non servi ; le scan est pilote côté Hub/membres (`getScanStatus` lecture seule, notification `/notify` propre au Hub). |

## Endpoints exposés **partiellement** ou avec dégradations documentées

- `getGenres` : répond une liste vide propre (genre non indexé en v1).
- `getAlbumList`/`getAlbumList2` : `byGenre`, `recent`, `frequent`, `highest`,
  `starred` → liste vide (non indexés en v1) ; `type` requis.
- `getRandomSongs` : `genre`/`musicFolderId` non filtrés (non indexés en v1).
- `getArtistInfo2`/`getTopSongs` : forwardés à un membre candidat, pas agrégés.
- Endpoints d'état utilisateur (`getNowPlaying`, `star`, `unstar`, `setRating`,
  `getStarred2`, file de lecture, signets, `scrobble`) : servis par la
  **bibliothèque de rattachement** de l'utilisateur (ADR 0005) ; sans elle,
  écriture → `403` code 50, lecture d'état → `200` vide. Le Hub ne stocke aucun
  état utilisateur.
- Playlists (ADR 0005 §5, amendé 2026-12-19) : `getPlaylists`/`getPlaylist`
  lus sur **tout le cluster** — playlists des autres membres vues par leur
  compte de service et marquées `readonly` ; écritures (`createPlaylist`,
  `updatePlaylist`, `deletePlaylist`) limitées à la bibliothèque de
  rattachement, toute écriture visant la playlist d'un autre membre étant
  refusée (code 50).
- Authentification : `apiKey`, token legacy `u`/`s`/`t`, `u`/`p` supportés ;
  extensions `formPost` et négociation de format (`f=json`/`f=jsonp`, XML par
  défaut) supportées.

## Propre au Hub (hors spec)

- `POST /notify?member=&token=` : notification de fin de scan d'un membre
  (fédération inter-serveurs, issue #8) — `src/facade/router.rs:139,834-865`.
- Formes `/rest/stream/{id}`, `/rest/download/{id}`, `/rest/getCoverArt/{id}` :
  ID composé en path (extension propre au Hub).
