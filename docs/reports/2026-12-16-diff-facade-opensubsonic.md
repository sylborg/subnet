# Diff facade du Hub ↔ spec OpenSubsonic — endpoints non exposés (v1)

État des lieux au **2026-12-24** (`main`, commit `b5e7002`), face à la spec au
commit `916f080` (2026-12-21) : **45 endpoints servis sur 87**, 42 absents.
Référencé depuis `docs/api/opensubsonic.openapi.yaml` (info.description).

## Méthode et sources

- **Facade** : routes réellement servies par le Hub — `src/facade/router.rs:44-134`
  (routes explicites) et `src/facade/router.rs:1306-1397` (`HOME_ENDPOINTS` +
  `home_routes`, endpoints d'état utilisateur forwardés à la bibliothèque de
  rattachement, ADR 0005).
- **Spec de référence** : OpenSubsonic — <https://opensubsonic.netlify.app/docs/endpoints/>
  et schéma OpenAPI officiel <https://opensubsonic.netlify.app/docs/openapi/>.
- Le document `docs/api/opensubsonic.openapi.yaml` documente en détail chaque
  endpoint **exposé ou consommé** ; ce rapport liste le **complément** (ce que
  la spec prévoit et que le Hub ne sert pas en v1) et les écarts de conformité.
- Les écarts marqués *(exécuté)* ont été constatés en appelant un Hub de test
  relié au stub ; les autres viennent de la lecture du code.

## Endpoints de la spec **non exposés** par la facade en v1

### Système
| Endpoint | Remarque |
|---|---|
| `tokenInfo` | Extension OpenSubsonic (infos sur une clé API) — non servi. |

### Navigation / métadonnées
| Endpoint | Remarque |
|---|---|
| `getArtistInfo` | Forme legacy ; seule `getArtistInfo2` est servie. |
| `getAlbumInfo`, `getAlbumInfo2` | Métadonnées d'album externes — non federées en v1. |
| `getSimilarSongs`, `getSimilarSongs2` | Titres similaires — non fédérés en v1. |
| `getSonicSimilarTracks`, `findSonicPath` | Extension `sonicSimilarity` — non servie. |

### Listes
| Endpoint | Remarque |
|---|---|
| `getSongsByGenre` | Le genre n'est pas indexé en v1 (`getGenres` répond une liste vide). |

### Recherche
| Endpoint | Remarque |
|---|---|
| `search` | Forme legacy ; `search2` et `search3` sont servis. |

### Retrieval média
| Endpoint | Remarque |
|---|---|
| `hls` | Non servi : la liste de lecture porterait le credential du compte de service (`src/facade/router.rs:91-93`). |
| `getTranscodeDecision`, `getTranscodeStream` | Extension `transcoding` — non servie, mais annoncée si un membre l'annonce (écart 2). |
| `getAvatar` | Non servi. |

### Partage, podcast, jukebox, radio, chat
| Endpoint | Remarque |
|---|---|
| `getShares`, `createShare`, `updateShare`, `deleteShare` | Partage public hors scope v1 (invariant : pas de retransmission de credentials finaux). |
| `getPodcasts`, `getNewestPodcasts`, `refreshPodcasts`, `createPodcastChannel`, `deletePodcastChannel`, `deletePodcastEpisode`, `downloadPodcastEpisode`, `getPodcastEpisode` | Podcasts hors scope v1. |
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

### Lecture en cours
| Endpoint | Remarque |
|---|---|
| `reportPlayback` | Extension `playbackReport` — non servie ; `scrobble` et `getNowPlaying` sont servis. |

### Scan
| Endpoint | Remarque |
|---|---|
| `startScan` | Non servi ; le scan est pilote côté Hub/membres (`getScanStatus` lecture seule, notification `/notify` propre au Hub). |

## Endpoints exposés **partiellement** ou avec dégradations documentées

- `getGenres` : répond une liste vide propre (genre non indexé en v1).
- `getAlbumList`/`getAlbumList2` : `byGenre` → liste vide (non indexé en v1) ;
  `recent`, `frequent`, `highest`, `starred` → bibliothèque de rattachement, sauf
  les listes communes (ADR 0008) ; `type` requis.
- `getVideos` : lu en direct chez les membres disponibles, non indexé ;
  `getVideoInfo`/`getCaptions` : servis par le membre propriétaire.
- `getRandomSongs` : `genre`/`musicFolderId` non filtrés (non indexés en v1).
- `getArtistInfo2`/`getTopSongs` : forwardés à un membre candidat, pas agrégés.
- Endpoints d'état utilisateur (`getNowPlaying`, `star`, `unstar`, `setRating`,
  `getStarred`, `getStarred2`, file de lecture, signets, `scrobble`) : servis par la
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
  extension `formPost` et négociation de format (`f=json`, XML par défaut)
  supportées ; voir les écarts 5, 8 et 9.

## Écarts de conformité sur ce qui est servi

1. **`/rest/download` sans `.view`** : route absente, réponse 501 *(exécuté)* ;
   seules `download.view` et les formes `/{id}` existent (`src/facade/router.rs:88-90`).
2. **Extensions annoncées** : `getOpenSubsonicExtensions` publie l'union des
   extensions des membres (`src/registry/mod.rs:156-177`). `transcoding` est donc
   annoncée sans être servie *(exécuté)* ; `apiKeyAuthentication` et `formPost`,
   que le Hub gère lui-même, disparaissent si aucun membre ne les annonce.
3. **`getOpenSubsonicExtensions` exige une authentification** *(exécuté, 401)* ;
   la spec impose un accès public.
4. **Enveloppe** : `type`, `serverVersion` et `openSubsonic` sont obligatoires
   dans toute réponse ; `type` n'est jamais émis, les deux autres seulement par
   `ping` (`src/facade/subsonic.rs:9-33`, `src/facade/router.rs:327`) *(exécuté)*.
5. **`p` en clair refusé** *(exécuté, 401)* : seule la forme hexadécimale, avec ou
   sans `enc:`, est acceptée (`src/identity/mod.rs:206-214`).
6. **Statut HTTP des erreurs** : 4xx/5xx (`src/error.rs:54`) là où le schéma
   OpenAPI de la spec décrit les échecs en HTTP 200. Le filtre fail2ban repose sur
   les 401 (ADR 0009) : ce choix ne peut pas changer sans revoir ce filtre.
7. **Morceaux servis depuis l'index** : `artistId`, `genre`, `size`,
   `contentType`, `suffix` et `bitRate` manquent (`src/facade/from_index.rs:104`)
   *(exécuté)*. Facultatifs dans la spec ; lus chez les membres
   (`src/client/models.rs:187-205`) mais non conservés (`src/index/model.rs:91-99`).
8. **Authentification** : `apiKey` accompagnée de `u` est acceptée au lieu de
   l'erreur 43, et une clé invalide répond 40 au lieu de 44
   (`src/identity/mod.rs:195-201`).
9. **`f=jsonp`** : réponse JSON simple, `callback` ignoré *(exécuté)*.

## Propre au Hub (hors spec)

- `POST /notify?member=&token=` : notification de fin de scan d'un membre
  (fédération inter-serveurs, issue #8) — `src/facade/router.rs:160,1081`.
- Formes `/rest/stream/{id}`, `/rest/download/{id}`, `/rest/getCoverArt/{id}` :
  ID composé en path (extension propre au Hub).
