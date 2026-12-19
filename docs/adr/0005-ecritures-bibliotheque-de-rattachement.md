# ADR 0005 — Écritures v1 : la bibliothèque de rattachement fait foi

- **Statut** : Proposé (à valider par revue humaine). Les arbitrages marqués « NOUVEAU, à valider » n'existaient pas avant cet ADR.
- **Date** : 2026-12-16
- **Rôle** : Architecte (`docs/ai/agents/architecte.md`). Sortie Markdown uniquement.
- **Issue** : #75 (D11). Débloque #77 (scrobble, nowPlaying), #78 (favoris, notes), #79 (playlists), #80 (file de lecture, signets).
- **Dépend de** : #76 (E5, fermée) — bibliothèque de rattachement et credential délégué par utilisateur (`UserConfig::home_member`/`home_user`/`home_credential`, `src/config.rs:74-89` ; `HomeAccount`, `src/identity/mod.rs:51-65`).

## Contexte

La facade n'expose que des endpoints de lecture. `scrobble` est acquitté sans effet (`src/facade/router.rs`, handler `scrobble`), `getPlaylists` renvoie une liste vide, et toute autre méthode d'écriture Subsonic (`star`/`unstar`, `setRating`, playlists, file de lecture, signets) tombe sur `rest_unknown` (501, code 0). Les clients (Ultrasonic notamment) affichent alors des erreurs ou des écrans vides, et l'écoute via le Hub ne laisse aucune trace.

Aucune décision d'architecture ne couvre ce périmètre. Le mainteneur a énoncé le modèle voulu : chaque utilisateur Hub est rattaché à **sa** bibliothèque (un membre du manifeste). Il lit tout le cluster ; toute écriture atterrit sur sa bibliothèque, **qui fait foi**. #76 a posé l'identité nécessaire (credential délégué). Cet ADR fixe le reste.

### Contraintes
- Invariant §3 : jamais de retransmission des credentials des utilisateurs finaux.
- Invariant §5 : l'index est un cache, pas une source de vérité.
- Invariant §1 : aucun ID nu dans une réponse.
- Invariant §6 (par extension) : un repli ne change jamais la sémantique de la requête.
- Spec OpenSubsonic uniquement : toutes les méthodes visées sont dans le noyau Subsonic (≤ 1.13 sauf `getPlayQueue`/`savePlayQueue`, 1.12, et `getStarred2`, 1.8).

## Décision

### 1. Où vit l'état utilisateur
Sur la bibliothèque de rattachement, et nulle part ailleurs. Le Hub ne stocke aucun état utilisateur (favoris, notes, playlists, file, signets, écoutes) : aucune entité SeaORM nouvelle, l'index reste un cache re-dérivable.

### 2. Identité
- Le client s'authentifie auprès du Hub avec ses identifiants **Hub** (inchangé).
- Toute requête vers la bibliothèque de rattachement part avec le **credential délégué** de l'utilisateur (`home_credential`, compte `home_user` sur ce membre), jamais avec ce que le client a envoyé (invariant §3), jamais avec le compte de service : c'est ce qui sépare les favoris de deux utilisateurs rattachés au même membre.
- Le catalogue du cluster reste lu avec les comptes de service (inchangé).

### 3. Résolution des identifiants
Un paramètre portant un identifiant (`id`, `albumId`, `artistId`, `songId`, `songIdToAdd`, `playlistId`, `current`) est un ID composé `membre.idLocal` :
- **Membre = bibliothèque de rattachement** : l'id local est transmis tel quel, même s'il est absent de l'index (le membre fait foi ; c'est aussi le cas des objets propres à l'utilisateur, comme les playlists).
- **Autre membre** : traduit via l'index. On cherche, dans le groupe de réconciliation de l'occurrence (`entry_key` : MBID, sinon clé heuristique), une occurrence de la bibliothèque de rattachement. S'il y en a plusieurs, on prend la plus petite par id local (déterministe).
- **Aucune occurrence** : le contenu est **hors bibliothèque**.

Les réponses de la bibliothèque sont réécrites en IDs composés `home.x` (`proxy::rewrite_ids`). Le champ `current` de `playQueue` porte aussi un identifiant et doit être réécrit.

### 4. Contenu hors bibliothèque — NOUVEAU, à valider
- **Règle générale** : la requête **entière** est refusée, **code 70** (« donnée introuvable »), HTTP 404, message explicite (« contenu hors bibliothèque de rattachement : `<id>` »). Aucun appel n'est fait à la bibliothèque, jamais d'écriture partielle silencieuse. Le code 70 est choisi plutôt que 0 parce qu'il dit exactement ce qui se passe : la donnée n'existe pas là où l'écriture doit atterrir. Les clients le traitent comme une erreur définitive.
- **Exception : `scrobble`**. Les clients mettent les scrobbles en file et réessaient sur erreur : une erreur permanente provoquerait des réessais en boucle. Les ids hors bibliothèque sont donc **ignorés** (avec leur `time` apparié), la réponse est `ok`. S'il reste des ids à transmettre, ils le sont ; sinon aucun appel n'est fait. L'abandon est tracé en `debug`.
- `savePlayQueue` suit la règle générale (refus), sans exception : la file n'est pas réessayée en boucle par les clients, et une file tronquée en silence fausserait la reprise multi-appareils.

### 5. Lecture de l'état
`getStarred2`, `getPlaylists`, `getPlaylist`, `getPlayQueue`, `getBookmarks`, `getNowPlaying` sont servis par la bibliothèque de rattachement avec le credential délégué, IDs réécrits en `home.x`.

Les champs `starred` et `userRating` des agrégats servis par l'index (`getAlbum`, `search3`…) ne reflètent pas l'état utilisateur en v1 (l'index est commun à tous les utilisateurs). Limite documentée, pas corrigée.

`getNowPlaying` ne montre que les écoutes en cours connues de la bibliothèque de rattachement : c'est cohérent avec le modèle (la bibliothèque fait foi).

**Amendement (2026-12-19, demande du mainteneur) — playlists lues sur tout le cluster.** `getPlaylists` ajoute à celles de la bibliothèque les playlists des autres membres, vues par leur **compte de service** et marquées `readonly` ; `getPlaylist` route vers le membre de l'id. Toute écriture visant la playlist d'un autre membre est refusée (code 50). Conséquence : tout utilisateur Hub rattaché voit les playlists, privées comprises, que voient les comptes de service.

### 6. Bibliothèque de rattachement indisponible
Statut `down` dans le registre : erreur propre (HTTP 503, code 0, « bibliothèque de rattachement indisponible »), **aucun repli sur un autre membre** (un repli changerait l'utilisateur, donc la sémantique de la requête). Pour `scrobble`, l'erreur est voulue : la panne est transitoire, le réessai du client est utile.

Erreur renvoyée par la bibliothèque elle-même (ex. code 70 sur un id de playlist inconnu) : propagée telle quelle (comportement existant de `Error::Client`).

### 7. Utilisateur sans bibliothèque de rattachement — NOUVEAU, à valider
L'utilisateur est en lecture seule.
- **Écritures** : refus, **code 50** (« non autorisé »), HTTP 403.
- **Lectures d'état** : réponse `ok` **vide** (`starred2`, `playlists`, `nowPlaying`, `bookmarks` vides ; pas de `playQueue`). C'est le comportement actuel de `getPlaylists` ; un client ne doit pas afficher d'erreur sur un onglet simplement vide.

### 8. Transport
Les requêtes vers la bibliothèque passent par le client existant (`OpenSubsonicClient`, GET). Le corps `formPost` reçu par le Hub est replié dans la query string (`form_post_to_query`) : la taille utile est bornée à ~64 Kio par la longueur maximale d'une URI (`http::Uri`, 65 534 octets), soit environ un millier de `songIdToAdd` par requête. Limite connue, acceptée en v1. Le passage en POST vers les membres qui annoncent `formPost` n'est pas fait en v1 (pas de besoin constaté).

### 9. v2 « Hub source de vérité » (piste notée, rien de préparé)
Un Hub qui stocke lui-même l'état utilisateur (favoris sur tout le cluster, sans refus hors bibliothèque).
- **Déclencheur** : les refus hors bibliothèque gênent à l'usage.
- **Coûts** : une base à sauvegarder et migrer (l'index cesse d'être le seul stockage et n'est plus un cache pur), la règle de bascule de l'ADR 0004 à revoir, une synchronisation avec l'état des membres.
- Rien n'est préparé dans le code v1.

## Impact sur les invariants

| Invariant | Impact |
|---|---|
| §1 IDs composés | Respecté : paramètres traduits depuis des IDs composés, réponses réécrites en `home.x` (y compris `current`). |
| §2 Périmètre défini par le membre | Respecté : le Hub n'écrit que là où l'utilisateur a un compte, avec ses droits sur ce membre. |
| §3 Credentials | Respecté : credential délégué résolu depuis l'environnement, jamais celui du client, jamais loggué. |
| §4 Noyau 1.13+ | Respecté : méthodes du noyau uniquement. |
| §5 Index = cache | Respecté : aucun état utilisateur stocké ; l'index ne sert qu'à traduire des ids. Un index périmé peut refuser à tort (code 70) : un rescan corrige. |
| §6 Fallback | Respecté : aucun repli vers un autre membre. |

## Conséquences
- Nouvelles routes facade : `scrobble` (réel), `getNowPlaying`, `star`, `unstar`, `setRating`, `getStarred2`, `getPlaylists` (réel), `getPlaylist`, `createPlaylist`, `updatePlaylist`, `deletePlaylist`, `savePlayQueue`, `getPlayQueue`, `createBookmark`, `getBookmarks`, `deleteBookmark`.
- Les écritures dépendent de la fraîcheur de l'index pour les contenus d'autres membres.
- Un utilisateur Hub sans `home_member` ne peut plus « scrobbler » sans erreur : `scrobble` renvoie 50 au lieu de `ok`. Changement de comportement à annoncer.

## Alternatives écartées
1. **Hub source de vérité dès la v1** : coûts du §9 sans besoin constaté.
2. **Hybride** (le Hub stocke seulement ce qui ne rentre pas dans la bibliothèque) : deux sources de vérité pour un même favori ou une même playlist, synchronisation impossible à rendre cohérente.
3. **Écrire sur le membre propriétaire de l'id** avec le compte de service : mélange les favoris de tous les utilisateurs et écrit sur un membre qui n'a rien partagé en écriture (invariant §2).
4. **Vérifier le login de l'utilisateur auprès de son membre** : retransmission des credentials finaux (invariant §3).

## Proposition de mise à jour de `docs/ai/architecture.md` (à appliquer par le mainteneur)

§4, point 3, remplacer :

> 3. **Gestionnaire d'identités** — mapping utilisateur Hub → comptes par membre (comptes de service).

par :

> 3. **Gestionnaire d'identités** — mapping utilisateur Hub → comptes par membre (comptes de service pour la lecture du catalogue) ; **bibliothèque de rattachement** par utilisateur, avec un credential délégué de son compte sur ce membre. Toute écriture (écoutes, favoris, notes, playlists, file de lecture, signets) et la lecture de l'état utilisateur passent par cette bibliothèque, qui fait foi ; un contenu sans occurrence sur elle est refusé (code 70, sauf `scrobble` ignoré). Le Hub ne stocke aucun état utilisateur (ADR 0005).
