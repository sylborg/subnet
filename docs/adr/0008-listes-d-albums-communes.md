# ADR 0008 — Listes d'albums communes (« mieux notés », « fréquemment joués »)

- **Statut** : Accepté (mainteneur, 2026-12-20), points « NOUVEAU » compris.
- **Date** : 2026-12-20
- **Dépend de** : ADR 0005 (bibliothèque de rattachement), qu'il amende.

## Contexte

`getAlbumList*` avec `type=recent|frequent|highest|starred` est servi par la bibliothèque de rattachement de l'utilisateur : chacun ne voit que ses écoutes et ses notes. L'esprit du projet est le partage : certaines listes ont plus de sens à l'échelle du cluster.

Un membre ne donne que les données du **compte qui l'interroge** : le compte de service ne voit ni les notes ni les écoutes des utilisateurs.

## Options

1. **Tout personnel** (état actuel). Rien à ajouter ; aucun partage.
2. **Agrégation à la lecture** avec les comptes délégués des utilisateurs du Hub. Aucun stockage ; `N` appels par liste.
3. **Le Hub enregistre écoutes et notes.** Classements exacts ; contredit l'ADR 0005 §1 (aucun état utilisateur), impose une base à sauvegarder, ignore l'historique existant.

**Retenue : option 2.**

## Décision

### 1. Répartition

| `type` | Portée |
|---|---|
| `highest` | commune |
| `frequent` | commune |
| `recent` | personnelle : sert à reprendre son écoute, et montre qui écoute quoi |
| `starred` | personnelle : sélection propre |

### 2. Configuration

Réglage du Hub `shared_lists`, défaut `["highest", "frequent"]`. `[]` rend tout personnel. Seules `highest` et `frequent` sont acceptées ; toute autre valeur est rejetée au chargement. Rendre `recent` ou `starred` communes, ou laisser chaque utilisateur choisir de contribuer, attendra un besoin.

### 3. Usage du compte délégué d'un autre utilisateur

Pour servir une liste commune à A, le Hub appelle la bibliothèque de B avec le credential délégué de B. L'ADR 0005 §2 n'envisageait ce credential que pour les requêtes de B : il est amendé, dans ces limites :

- lecture seule, `getAlbumList2` avec `type` dans `shared_lists`, sans paramètre du client de A ;
- la réponse à A ne porte ni nom d'utilisateur, ni les champs propres à B (`userRating`, `starred`, `playCount`, `played`).

L'agrégation n'anonymise pas un petit cercle : à deux utilisateurs, chacun déduit les goûts de l'autre.

### 4. Calcul

- **Contributeurs** : les utilisateurs du Hub qui ont une bibliothèque de rattachement. Les personnes qui utilisent un membre en direct ne comptent pas. Un utilisateur sans bibliothèque voit les listes communes sans y contribuer (amende l'ADR 0005 §7 pour ces deux listes).
- **Lecture** : pour chaque contributeur, les 500 premiers albums de la liste (maximum de la spec).
- **Regroupement** : par `entry_key` de l'index, comme ailleurs ; l'album exposé est l'occurrence que choisit la politique de source. Un album absent de l'index est ignoré.
- **`frequent`** : somme des `playCount` ; à défaut de `playCount`, l'album compte pour une écoute.
- **`highest`** : moyenne des `userRating` des seuls contributeurs qui ont noté, puis nombre de notes. Sans `userRating`, l'album n'est pas classé.
- **Égalités** : `entry_key`, pour que la pagination soit stable.
- **Pagination** : `size` et `offset` sur la liste fusionnée.
- **Panne** : un contributeur dont le membre est `down` ou en erreur est sauté ; la liste reste servie (les listes personnelles, elles, échouent).
- **Cache** : liste fusionnée gardée en mémoire 60 s par `type`, rien sur disque.

**Amendement (2026-12-20, constaté au déploiement)** : un serveur Subsonic refuse `highest` sur `getAlbumList2`. Le Hub lit alors `getAlbumList` (vue dossiers), même compte et mêmes limites, et retrouve chaque album dans l'index par titre et artiste. Un classement périmé est servi aussitôt et recalculé en tâche de fond.

## Impact sur les invariants

| Invariant | Impact |
|---|---|
| §1 IDs composés | Respecté : les albums exposés viennent de l'index. |
| §2 Périmètre | Respecté : seul ce que le compte délégué voit est lu. Un album que seul B peut voir n'apparaît que s'il est déjà dans l'index, donc visible du compte de service. |
| §3 Credentials | Aucun credential client retransmis ; **usage élargi** du credential délégué (§3 ci-dessus). |
| §4 Noyau / dégradation | `getAlbumList2` est au noyau ; `playCount` et `userRating` absents dégradent le classement sans erreur. |
| §5 Index = cache | Respecté : aucun état stocké. |

## Conséquences

- Coût : un appel par contributeur et par liste, une fois par minute au plus.
- Classement approché : un album hors des 500 premiers de chaque contributeur est ignoré.
- Code touché : `src/facade/` (fusion), `src/config.rs` (`shared_lists`), lecture de l'index par id local ; documentation OpenAPI.

## À vérifier avant de développer

Sur les deux serveurs déployés, que `getAlbumList2` renvoie `playCount` pour `frequent` et `userRating` pour `highest`. Sinon le classement commun perd son sens sur le membre concerné.

## Alternatives écartées

- **Compte de service seul** : il ne voit pas l'état des utilisateurs.
- **Moyenne fournie par le membre (`averageRating`)** : extension inégalement servie, et limitée à un membre.
