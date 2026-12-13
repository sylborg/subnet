# ADR 0002 — Révision du schéma de l'index global : confrontation avec l'ADR 0001b

- **Statut** : **Accepté** (revue humaine, 2026-12-13). Amende l'ADR 0001b (schéma SQL) ; 0001b passe à « Remplacé par 0002 » pour les points listés en §Décision.
- **Date** : 2026-12-06 ; accepté le 2026-12-13
- **Rôle** : Architecte (`docs/ai/agents/architecte.md`). Sortie Markdown uniquement ; aucun code ni migration SQL n'est écrit ici, les DDL évoqués sont descriptifs.
- **Périmètre** : `src/index/store.rs`, `src/index/model.rs`, `src/index/scan.rs`, `src/query/engine.rs`, `src/app.rs`, `src/domain.rs` ; ADR `docs/adr/0001b-schema-index-global-sqlite.md`.

## Contexte

### Question de conception
Le schéma que propose l'ADR 0001b (option A : table unique enrichie) suffit-il à porter l'index global v1 tel que le définissent `docs/ai/architecture.md` §2.1 et §4.4–4.6 et `docs/ai/invariants.md` §1 et §5 ? Sinon, quel est le schéma v1 le plus léger qui y suffit ?

### État du code (vérifié le 2026-12-06)
- Une seule table `index_entries` : PK `(member, local_id)`, index sur `mbid` (`src/index/store.rs:22-41`).
- L'écriture passe par `INSERT OR REPLACE`, une ligne par appel, en autocommit (`store.rs:44-61`).
- **Le scan est un bouchon** : `scan_member` renvoie `Ok(0)` et n'écrit rien (`src/index/scan.rs:21-28`, TODO(J1)). L'index est donc vide partout, il n'y a **aucune donnée à migrer** et le schéma peut encore être redéfini sans coût.
- Le registre n'est construit qu'au démarrage, depuis la config. Il n'y a pas de rechargement du manifeste à chaud (`src/registry/mod.rs:30-42`).
- Le routeur de flux n'utilise pas l'index : il résout directement `ComposedId → membre` (`src/stream/router.rs:43-67`).

### Confrontation point par point avec l'ADR 0001b

| # | Affirmation de 0001b | Verdict | Preuve |
|---|---|---|---|
| 1 | Pas de purge possible des entrées orphelines, donc §5 n'est pas réalisable | **Confirmé** | `store.rs:44-105` : aucune opération de suppression |
| 2 | `match_status` n'est pas contraint et toute valeur inconnue devient `WeakMatch` | **Confirmé** | `store.rs:117-121` |
| 3 | L'index composite `(artist, album, title, year)` fait passer `search` et le fallback d'un full scan à une recherche indexée | **Infirmé** | `LIKE '%…%'` (`store.rs:90-94`) : un joker en tête interdit l'usage d'un B-tree, et le `OR` sur 3 colonnes aussi. Le fallback compare titre/artiste/année (invariants §5) : avec `album` en 2ᵉ position, le préfixe de l'index ne sert pas. Les chaînes ne sont pas normalisées (casse, accents), donc une égalité stricte ne réconcilie presque rien. |
| 4 | Ni WAL ni busy_timeout, d'où des `SQLITE_BUSY` | **Partiellement infirmé** | sqlx fixe déjà `busy_timeout = 5 s` par défaut (`sqlx-sqlite-0.8.6/src/options/mod.rs:201`). WAL n'est effectivement pas activé (`options/mod.rs:177-181`). |
| 4bis | (non vu par 0001b) | **Risque réel, plus grave** | `spawn_periodic_scan` et `trigger_rescan` peuvent lancer `scan_all` **en même temps** sur les mêmes membres (`src/app.rs:60-84`). Avec la purge « par génération » de 0001b, deux générations concurrentes d'un même membre suppriment les lignes l'une de l'autre. Le problème est sémantique, pas un simple verrou SQLite. |
| 5 | Les jokers LIKE ne sont pas échappés | **Confirmé** | `store.rs:90` |
| 6 | `search3` ne déduplique pas les morceaux | **Confirmé, et c'est pire** | Les artistes et albums sont dédoublonnés **par nom** (`String`), pas par MBID, et renvoyés **sans ID** (`src/query/engine.rs:35-40`). La facade ne peut donc pas les rendre navigables (`getArtist`/`getAlbum`). |
| 7 | La PK `(member, local_id)` « réalise la stabilité d'ID (§1) » | **Infirmé** | §1 exige un ID stable « tant que le MBID ne change pas ». L'`idLocal` appartient au membre, et la spec Subsonic ne garantit pas sa stabilité d'un scan du membre à l'autre (fichier déplacé, retagué, base reconstruite). Le MBID peut donc rester identique alors que la PK change. La PK identifie une *occurrence*, pas une *entrée*. |
| 8 | Option A + « purge des entrées non rafraîchies d'une génération à l'autre », option C écartée comme « plus complexe » | **Incohérent** | La purge par génération *est* le mécanisme de C. Elle n'est sûre que si l'on sait que le scan du membre **s'est terminé avec succès**. Sinon, un scan interrompu (timeout, membre tombé, `scan.rs:32-39` journalise et continue) efface le catalogue du membre. Cette information d'état est exactement ce que A n'a pas. `scanned_at` et `scan_id` sont par ailleurs redondants. |
| 9 | (non vu par 0001b) | **Manque** | Il n'y a pas de colonne `score` alors que l'architecture annonce un « fallback heuristique avec score » (`docs/ai/architecture.md:34`). Il n'y a pas non plus de clé de regroupement : le résultat d'une réconciliation heuristique (quelle occurrence va avec quelle autre) **n'est pas stockable**, et `match_status` n'a pas de référent. |
| 10 | (non vu par 0001b) | **Manque** | Il n'y a pas de type d'entité (morceau, album, artiste) ni d'ID local parent. Or la v1 repose sur l'index seul (`architecture.md:35`) et la facade doit servir `getArtists`/`getAlbum*` (`architecture.md:31`). Le schéma ne connaît que des morceaux, avec l'album et l'artiste réduits à des chaînes. |
| 11 | (non vu par 0001b) | **Fragilité** | `ComposedId::from_str` coupe au premier `.` (`src/domain.rs:44-46`), et aucun contrôle n'interdit un `.` dans `members[].id` (`src/config.rs:33`). Un membre `nd.maison` produit des IDs mal découpés. |
| 12 | (non vu par 0001b) | **Écart avec §7** | `Row::get` panique en cas d'erreur de décodage (`store.rs:117, 123-131`). C'est l'équivalent d'un `unwrap()` hors tests. |
| 13 | Références `fichier:ligne` | **Approximatives** | Par exemple `store.rs:86` (au lieu de 90), `114-118` (au lieu de 116-121), `26-43` (au lieu de 22-41). |
| 14 | « Migration douce à prévoir » | **Sans objet** | Aucune donnée n'existe (scan bouchon). De plus, `CREATE TABLE IF NOT EXISTS` (`store.rs:24`) ne fait jamais évoluer un schéma existant : une stratégie de version est nécessaire de toute façon. |

**Conclusion de la confrontation** : 0001b pose un bon diagnostic sur les points 1, 2, 5 et 6, et a raison d'écarter la normalisation lourde (son option B) et le statu quo. En revanche, son option A ne tient pas trois de ses promesses : les performances (point 3), la stabilité §1 (point 7) et une purge sûre (point 8). Elle ignore aussi deux besoins structurants de la v1 : le regroupement des occurrences (point 9) et le type d'entité (point 10).

## Options

### Option 1 — ADR 0001b option A, corrigée a minima
On garde A et on y ajoute : `score`, `kind`, l'échappement LIKE, le retrait de l'index composite et l'interdiction des scans concurrents.
- **Avantages** : delta minimal par rapport à 0001b.
- **Coûts** : pas de clé de regroupement, donc pas de dédoublonnage des morceaux ni de fallback multi-instances (`architecture.md:36`) ; purge toujours fragile sans état de scan.
- **Invariants** : §5 (orphelines) réalisable mais risqué ; §1 non traité.
- **Risque v1** : faible tout de suite, mais la dette se paiera dès J1 (implémentation du scan).

### Option 2 — Table d'occurrences avec clé d'entrée et table d'état de scan par membre (recommandée)
1. **`index_entries`** (une ligne par occurrence sur un membre, PK `(member, local_id)` inchangée) :
   - `kind` contraint par CHECK : `artist | album | track` ;
   - `parent_local_id` : album d'un morceau, artiste d'un album, sur le **même** membre ;
   - `mbid` ;
   - `entry_key TEXT NOT NULL` indexée : clé interne de regroupement. Elle vaut `mbid:<uuid>` si un MBID est présent, sinon la clé du groupe auquel l'heuristique a rattaché l'occurrence, sinon une clé propre à l'occurrence ;
   - `match_status` contraint par CHECK, avec la cohérence `exact_mbid ⇒ mbid NOT NULL` ;
   - `score` : réel dans [0,1], NULL si `exact_mbid` ;
   - les métadonnées d'affichage ;
   - les colonnes **normalisées** `title_norm` et `artist_norm`, calculées côté Rust (minuscules, sans accents ni ponctuation), avec un index `(kind, title_norm, artist_norm, year)` pour le fallback ;
   - `scan_id`.
2. **`member_scans`** (**une ligne par membre**, pas d'historique) : `member` (PK), `scan_id` courant, `status` (`running | complete | failed`), `finished_at`.

Règles associées (contraintes de conception, à implémenter par la brique 4) :
- **Scan transactionnel par membre** : les écritures se font par lots dans une transaction. La purge `DELETE … WHERE member = ? AND scan_id <> ?` n'a lieu **qu'à la fin d'un scan complet**, dans la même transaction. Un scan en échec ne supprime rien : l'index reste un cache périmé mais cohérent.
- **Un seul scan à la fois par membre** : un verrou par membre côté Rust, qui couvre à la fois le scan périodique et `/notify`.
- **Upsert par `ON CONFLICT DO UPDATE`** (au lieu de `INSERT OR REPLACE`, qui fait un delete puis un insert) : `entry_key` est conservée tant que le MBID de l'occurrence ne change pas. C'est ce qui réalise §1 au niveau de l'entrée.
- **Purge des membres absents du registre** au démarrage (même point que 0001b), à brancher aussi sur un futur rechargement du manifeste.
- **`search`** : `LIKE` échappé avec une clause `ESCAPE`, sans index trompeur, ce qui reste acceptable pour un cluster fermé de petite taille. Le passage à FTS5 se fera sur métrique de latence. FTS5 est disponible sans dépendance nouvelle : la feature `sqlite` de sqlx embarque SQLite (`sqlx-0.8.6/Cargo.toml:478-480`) compilé avec `SQLITE_ENABLE_FTS5` (`libsqlite3-sys-0.30.1/build.rs:129`).
- **Connexion** : WAL explicite via `SqliteConnectOptions`, pour que les lectures de la facade ne soient pas bloquées par la transaction d'un scan. On garde le `busy_timeout` par défaut, mais on l'écrit explicitement.
- **Lecture stricte** : `try_get`, et une valeur `match_status` inconnue produit une erreur typée, pas `WeakMatch`.
- **IDs de membre** : refus au chargement de la config de tout `id` contenant `.`, et CHECK équivalent en base.

- **Avantages** : dédoublonnage MBID et heuristique par `GROUP BY entry_key`, sans jointure sur le chemin de lecture. Fallback multi-instances possible (`entry_key → occurrences`). Navigation artiste/album depuis l'index seul. Purge sûre. Score tracé (§5 « mode dégradé tracé »).
- **Coûts** : deux tables au lieu d'une ; normalisation côté Rust ; un verrou par membre.
- **Invariants** : §1 (IDs composés) inchangé, car les IDs exposés restent `membre.idLocal` et `entry_key` reste **interne**. §5 réalisé (orphelines, cache, pivot MBID, dégradé tracé). Aucun couplage hors spec : `kind`, le parent, le MBID et les métadonnées viennent tous des réponses standard `getArtists`/`getArtist`/`getAlbum`.
- **Risque v1** : faible, car le scan n'est pas encore écrit (pas de régression possible).

### Option 3 — Normalisation complète : `entries` canoniques + `occurrences` liées par FK
- **Avantages** : métadonnées canoniques stockées une seule fois.
- **Coûts** : jointure systématique, choix et mise à jour des métadonnées canoniques à chaque scan, invalidation quand des occurrences partent. Gain nul pour un petit cluster.
- **Risque v1** : moyen ; alourdit la v1 sans nécessité (même motif que le rejet de l'option B de 0001b).

### Option 4 — 0001b option A telle quelle
Écartée : points 3, 7 et 8 de la confrontation.

## Décision

**Option 2.** Par rapport à 0001b :
- **Conservé** : table d'occurrences unique avec PK `(member, local_id)` ; purge des membres absents au démarrage ; CHECK sur `match_status` ; échappement LIKE ; WAL ; rejet de la normalisation lourde.
- **Remplacé** : l'index composite `(artist, album, title, year)` devient un index sur les colonnes normalisées `(kind, title_norm, artist_norm, year)` ; `scanned_at` + `scan_id` deviennent `scan_id` + `member_scans` ; la purge par génération non gardée devient une purge transactionnelle après un scan complet ; `INSERT OR REPLACE` devient `ON CONFLICT DO UPDATE`.
- **Ajouté** : `kind`, `parent_local_id`, `entry_key`, `score`, verrou de scan par membre, lecture stricte, interdiction du `.` dans les IDs de membre.

Justification par les arbitrages tranchés : l'index pré-calculé v1 sert seul la facade (`architecture.md` §2.1 et §4.5). Il doit donc porter les entités navigables et le regroupement, sinon le dédoublonnage et le fallback multi-instances (§4.6) n'ont pas de support. Le cluster est fermé et petit, d'où des lectures dénormalisées sans jointure et LIKE avant FTS5. Enfin, « l'index est un cache » (invariants §5) motive une purge qui ne détruit jamais sur un scan incomplet.

**NOUVEAU, à valider** : stratégie d'évolution du schéma par `PRAGMA user_version`. En cas d'écart de version, le Hub **supprime et reconstruit** l'index par rescan au lieu de migrer. C'est cohérent avec « l'index est un cache », et les IDs exposés (`membre.idLocal`) ainsi que les clés `mbid:` survivent à la reconstruction. Seuls les regroupements heuristiques sont recalculés.

**QUESTION OUVERTE, à trancher par un humain (pas par l'architecte)** : invariants §1 « Stabilité » contre IDs composés. L'ID exposé `membre.idLocal` hérite de l'(in)stabilité de l'`idLocal` du membre, que le Hub ne contrôle pas. L'option 2 garantit la stabilité de l'*entrée* (`entry_key`) mais pas celle de l'*ID exposé*. Pour garantir aussi l'ID exposé, il faudrait un identifiant Hub dérivé du MBID, ce qui modifierait le format d'ID imposé par §1 : hors du mandat de l'architecte. La formulation de l'invariant dans `docs/ai/invariants.md` est à préciser.

## Conséquences

- **Positives** :
  - tests dédiés possibles pour §5 : retrait d'un membre, d'où purge au démarrage ; scan interrompu, d'où aucune perte ; scans concurrents, d'où un seul scan effectif ;
  - test dédié §1 au niveau de l'entrée : même MBID, nouvel `idLocal`, même `entry_key` ;
  - `search3` peut renvoyer des artistes et albums avec ID composé, dédoublonnés par `entry_key` ;
  - le routeur de flux peut se rabattre sur une autre occurrence de la même entrée.
- **Négatives** : la brique 4 grossit (normalisation, verrou, transaction) ; le choix de l'occurrence « représentative » d'un groupe (métadonnées affichées, ID exposé) reste une règle à définir (préférence configurable, `architecture.md:36`).
- **Vérifications explicites du rôle** :
  - *Viole un invariant ?* Non. Les IDs composés sont inchangés et `entry_key` n'est jamais exposée. `allowNested` n'est pas touché ; le schéma reste à deux segments de provenance (`member`, `local_id`), conforme à la profondeur 1, et une provenance plus longue relève de la v2.
  - *Alourdit la v1 ?* Modérément (une table d'une ligne par membre), mais l'option supprime des impasses qui bloqueraient J1, `getAlbum*` et le fallback multi-instances.
  - *Couplage hors spec ?* Non : uniquement des champs OpenSubsonic standard (`id`, `parent`/`albumId`/`artistId`, `musicBrainzId`, `title`, `artist`, `album`, `year`).
  - *Nouvel arbitrage ?* Oui, un seul : la stratégie suppression puis reconstruction, marquée « NOUVEAU, à valider ». Plus une question ouverte sur §1, renvoyée à un humain.

## Alternatives écartées

- **Option 1 (0001b corrigée a minima)** : sans `entry_key` ni état de scan, le dédoublonnage, le fallback multi-instances et la purge sûre restent impossibles. Le coût est seulement repoussé à J1.
- **Option 3 (normalisation complète)** : alourdit la v1 sans bénéfice pour un cluster fermé de petite taille ; à réévaluer avec le mode hybride v2.
- **Option 4 (0001b telle quelle)** : promesses de performances, de stabilité et de purge non tenues (points 3, 7 et 8).
- **FTS5 dès la v1** : disponible sans dépendance nouvelle, mais ajoute des triggers ou une table virtuelle à maintenir. On ne le déclenche que sur métrique.
