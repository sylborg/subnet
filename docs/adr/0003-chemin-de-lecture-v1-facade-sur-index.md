# ADR 0003 — Chemin de lecture v1 : réaligner la facade sur l'index global (revue de fin J1/J2)

- **Statut** : Proposé (à valider par revue humaine). **Revue partielle effectuée le 2026-12-13** : ADR 0002 accepté ; stratégie de schéma tranchée (ADR 0004, option 3b `sea-orm-migration`) ; collision de numérotation ADR levée (0001 → 0001b) ; ID exposé conservé (`membre.idLocal`) ; arbitrage §2.4 révisé (relais par défaut en v1).
- **Date** : 2026-12-13
- **Rôle** : Architecte (`docs/ai/agents/architecte.md`). Sortie Markdown uniquement : aucun code, aucune migration.
- **Base examinée** : `origin/main` @ `f941775` (merge #47, B4).
- **Dépend de** : ADR 0002 (schéma de l'index), qui est toujours « Proposé » et doit être accepté avant cet ADR (voir §Décision, étape 1).

## Contexte

### Question de conception
Les jalons J1 (« Index global construit et consultable, 2 membres, réconciliation MBID ») et J2 (« un client navigue et cherche sur tout le cluster ») sont présentés comme terminés. La revue doit répondre à une question : **le chemin de lecture actuel de la facade respecte-t-il l'arbitrage tranché §2.1 de `docs/ai/architecture.md` (index pré-calculé en v1, moteur de requêtes v1 = « index seul », §4.5) ? Sinon, faut-il réaligner le code ou réviser l'arbitrage ?**

### État du suivi (GitHub, 2026-12-13)
- **J1** : 6 issues fermées, 2 ouvertes : **#9 C1 (scanner incrémental)** et **#10 C2 (réconciliation MBID)**. Ce sont précisément les deux issues qui portent la promesse du jalon.
- **J2** : 2 issues fermées (#7, #8), 5 ouvertes : **#13 D1, #14 D2 (browse fédéré), #15 D3 (search3 fédéré)**, #11 C3, #20 E3.
- B3 (#7) et B4 (#8), fermées dans J2, relèvent fonctionnellement du registre (épopée B) et non du parcours client.

Le code fournit déjà une partie de D2/D3 (proxy), mais **pas comme l'architecture le prévoit** (voir ci-dessous).

### Constats (vérifiés dans le code)

**A. La facade n'utilise pas l'index : la v1 fonctionne en fan-out (mode v2).**
1. `search3`, `getArtists` et `getAlbumList*` interrogent **en direct** tous les membres disponibles puis fusionnent les réponses JSON (`src/facade/router.rs:171-187`, `204-232`, `252-265`).
2. `QueryEngine` est construit (`src/app.rs:47`) mais n'est **jamais appelé** depuis la facade. `search3` et `resolve` (`src/query/engine.rs`) sont du code mort.
3. L'index est donc écrit (scan) mais **jamais lu par un client**. Le critère « consultable » de J1 n'est rempli que par la CLI et les tests.
4. Conséquence directe : **aucune réconciliation MBID n'est visible côté client.** `merge_array_by_id` déduplique par ID composé (`src/facade/proxy.rs:96-102`). Or deux membres produisent toujours des IDs composés différents (`m1.x` ≠ `m2.y`), si bien que le dédoublonnage inter-membres ne fait **jamais rien**. Un album présent sur deux membres apparaît deux fois dans `search3`, `getAlbumList2` et `getArtists`.

**B. Le fan-out actuel n'est pas robuste, même en tant que v2 anticipée.**
5. Un seul membre en erreur fait tomber toute la requête : `call_raw(...).await?` dans la boucle (`src/facade/router.rs:182, 227, 260`). Cela contredit invariants §4 (« son absence réduit la requête, ne la fait pas tomber »). B3 ne retire un membre qu'après un ping KO, d'où une fenêtre de 30 s pendant laquelle toute recherche échoue.
6. Les appels sont séquentiels : la latence de `search3` est la **somme** des latences des membres, chacune bornée par `member_request_timeout_secs`.
7. **Bug de fusion `getArtists`** : `merge_artists` lit `src.get("artists").get("index")` alors que `src` vaut déjà `payload["artists"]` (`src/facade/proxy.rs:124-139`). Le `let … else { return; }` sort à chaque fois : **les artistes du 2ᵉ membre et des suivants ne sont jamais fusionnés.** Aucun test à deux membres ne couvre `getArtists` (seul `search3` est testé à deux membres, `tests/b3_health.rs:135`).
8. `rewrite_ids` laisse passer **tel quel** un ID local contenant `.`, avec un simple warning (`src/facade/proxy.rs:53-55`). Cela produit un ID « nu » dans une réponse API, alors que invariants §1 l'interdit. La facade devrait omettre l'élément, pas le transmettre.

**C. Le scanner ne respecte pas les règles de l'ADR 0002 (resté « Proposé »).**
9. **Purge destructive en tête de scan** : `delete_member` est appelé **avant** le parcours (`src/index/scan.rs:87`), puis chaque album en échec est sauté (`src/index/scan.rs:164`). Un scan interrompu (membre qui tombe, 504 répétés) **vide le catalogue du membre** dans l'index. L'ADR 0002 l'avait identifié (point 8) et prescrit une purge transactionnelle **en fin** de scan complet.
10. **Scans concurrents sur un même membre** : le scan périodique (`src/app.rs:86-99`) et chaque `POST /notify` (`src/app.rs:105-124`, un `tokio::spawn` par appel) peuvent tourner en même temps. L'un efface ce que l'autre écrit. Aucun verrou par membre, aucun dédoublonnage. `/notify` est désormais authentifié (B4), ce qui limite la source mais ne supprime pas la course.
11. **Pas de purge des membres absents au démarrage** : `delete_member` n'est appelé que depuis le scan. Un membre retiré du manifeste laisse ses entrées indéfiniment, et le test dédié exigé par invariants §5 (« pas d'orphelines ») n'existe pas.
12. **« Heuristic » est une étiquette, pas une réconciliation** : le scan marque `Heuristic` toute piste sans MBID (`src/index/scan.rs`, construction des `IndexEntry`), mais aucun regroupement n'est calculé (pas d'`entry_key`, pas de score). C'est exactement le contenu de C2 (#10), toujours ouvert.
13. L'index ne connaît **que des morceaux** (pas de `kind`, pas de parent : `src/index/store/entity/index_entry.rs`). `getArtists`, `getAlbumList2` et `getArtist` **ne peuvent pas** être servis depuis l'index actuel. Cela explique sans doute le recours au fan-out.
14. Points déjà relevés par l'ADR 0002 et toujours présents : statut inconnu lu comme `WeakMatch` (`src/index/store/entries.rs:48`), jokers LIKE non échappés (`entries.rs:157`), DDL `IF NOT EXISTS` sans stratégie de version (`src/index/store/schema.rs`).

**D. Constat de sécurité hors périmètre de lecture, mais bloquant pour J3.**
15. **Le mode direct remet au client final les credentials du compte de service.** `StreamRouter::resolve` construit la 302 avec `client.stream_url(...)` (`src/stream/router.rs:51-66`), et `signed_url` y ajoute `base_query()`, qui contient l'auth du compte de service (`apiKey`, ou `u`/`s`/`t`) (`src/client/mod.rs:198-206, 324-329`). C'est le scénario **N5** de `docs/reports/security/2026-12-06-audit-contre-expertise.md:168-171`, que l'auditeur demandait de « refuser explicitement en revue ». Il est aujourd'hui **réalisé**. Un couple `s`/`t` Subsonic n'expire pas : c'est un credential **perpétuel**, qui donne accès à toute l'API du membre dans le périmètre du compte de service. Cela viole invariants §3 (« jamais de jeton perpétuel ») et §2 (« le membre reste maître de son périmètre »). Le jeton `subnetToken` ajouté n'est vérifié par personne (C4 de la contre-expertise).
16. `IdentityManager::account_for` (`src/identity/mod.rs:120`) n'est toujours appelé nulle part : tous les utilisateurs Hub partagent un même compte de service par membre. C'est acceptable en v1 (#20 E3 ouverte), mais à garder en tête pour 15.

**E. Écarts de gouvernance.**
17. **Changement de stack sans ADR** : le stockage est passé de sqlx à **SeaORM** (commit `83f0adc`, `Cargo.toml` : `sea-orm = "2.0.4"`). `AGENTS.md` (§Stack) annonce toujours « sqlx (index) ». Ce n'est pas un invariant, mais c'est un arbitrage de stack non tracé.
18. **Numérotation ADR en collision** : deux fichiers `0001-*` coexistent (`0001-convention-ids-composes.md`, `0001-schema-index-global-sqlite.md`). L'ADR 0002 « amende l'ADR 0001 » de façon ambiguë.
19. `subsonic_stub` (fixture de test, 675 lignes) est un module **public de la lib de production** (`src/lib.rs:24`) et fait donc partie du binaire livré.

### Points sains (à conserver)
- Les IDs composés sont des newtypes, parsés depuis la droite, validés à l'écriture en base (`src/domain.rs`, `src/index/store/entries.rs` dans `upsert_batch`).
- Toutes les routes `/rest/*` passent par l'authentification (`src/facade/router.rs:65`). Les paramètres d'auth du client ne sont jamais retransmis (`src/facade/proxy.rs:30-39`).
- Le scan ne parcourt que le noyau 1.13+, avec pagination, concurrence bornée et retry sur les erreurs transitoires (`src/index/scan.rs`). Les upserts passent par `ON CONFLICT DO UPDATE`, en une transaction par album. WAL est activé (`src/index/store/mod.rs`).
- `/notify` est authentifié par membre et cible le membre notifié (B4). Les constats C1, N1 et N2 de la contre-expertise sont corrigés.
- La santé est continue et la bascule `down` immédiate (B3).

## Options

### Option 1 — Réaligner : agrégats servis par l'index, détails acheminés au membre propriétaire (recommandée)
Séparer les endpoints de lecture en deux classes :
- **Agrégats multi-membres** (`search3`, `getArtists`, `getAlbumList*`) : servis **exclusivement depuis l'index** via `QueryEngine`, dédoublonnés par `entry_key` (ADR 0002). L'occurrence représentative d'un groupe est choisie par une règle déterministe : membre disponible d'abord, puis préférence configurable (`architecture.md:36`), puis ordre du manifeste.
- **Accès par ID composé** (`getArtist`, `getAlbum`, `getCoverArt`, `stream`) : **acheminés au seul membre propriétaire** (code actuel, conservé). Il ne s'agit pas d'un fan-out : la requête va au membre désigné par la provenance de l'ID, exactement comme le routeur de flux. Cela respecte « l'index est un cache, le membre fait foi » (invariants §5).
- **Prérequis** : ADR 0002 accepté et implémenté dans C1/C2 (`kind`, `parent_local_id`, `entry_key`, `member_scans`, purge en fin de scan, verrou par membre).
- **Avantages** : conforme à §2.1 et §4.5 sans révision. Réconciliation MBID enfin visible du client. Latence de `search3` indépendante du nombre et de l'état des membres. Un membre lent ou en panne ne fait plus échouer la recherche. Supprime les bugs 5, 6 et 7 par construction, puisque la fusion JSON multi-membres disparaît des agrégats.
- **Coûts** : C1/C2 à livrer réellement ; `QueryEngine` à étoffer (artists, albums, albumList par type) ; sérialisation Subsonic depuis l'index (les champs disponibles sont limités à ce que le scan collecte) ; fraîcheur bornée par le scan et `/notify`.
- **Impact invariants** : aucun violé. Réalise §5 (pivot MBID, orphelines). §1 inchangé (IDs exposés `membre.idLocal`).
- **Risque v1** : moyen, car c'est un refactoring du chemin de lecture. Mais les tests d'intégration existants (a5, b3) fixent déjà le contrat de la facade.

### Option 2 — Entériner le fan-out comme v1 et réviser l'arbitrage §2.1
Garder le proxy actuel, le corriger (appels parallèles, tolérance aux pannes partielles, bug `merge_artists`) et ajouter une fusion par MBID **à la volée** sur les payloads JSON.
- **Avantages** : la façade « marche » déjà avec deux membres ; fraîcheur maximale.
- **Coûts** : contredit un arbitrage tranché (§2.1 et §4.5 : « v1 index seul ; v2 + fan-out »), donc **NOUVEAU, à valider**. L'index ne sert plus qu'au routage, la réconciliation devient une heuristique sur JSON hétérogène à chaque requête, et `search3` ne fonctionne qu'avec des membres capables de `search3` cohérents entre eux. La latence et la disponibilité dépendent du membre le plus lent. Les fonctions qui exigent une vue globale (statistiques C4, sélection d'instance C3, fallback E4) n'ont alors plus de support.
- **Risque v1** : faible à court terme, élevé ensuite. Cela revient à faire la v2 sans en avoir les garde-fous (cache, merge, budget de latence).

### Option 3 — Hybride immédiat : index d'abord, fan-out en complément
Servir depuis l'index et compléter par un fan-out court quand l'index est vide ou périmé.
- **Avantages** : meilleure fraîcheur.
- **Coûts** : c'est exactement le « mode hybride v2 » (§2.1). Les deux chemins sont à maintenir, la fusion index et live reste à définir, et la v1 s'en trouve alourdie.
- **Risque v1** : élevé. Écartée pour la v1, conformément à l'arbitrage.

## Décision

**Option 1**, en trois étapes ordonnées :

1. **Accepter l'ADR 0002** (schéma : `kind`, `parent_local_id`, `entry_key`, `score`, `member_scans`), puis l'implémenter dans **#9 C1** et **#10 C2**, avec ces contraintes :
   - purge transactionnelle **en fin** de scan complet uniquement (corrige 9) ;
   - un seul scan en cours par membre, partagé entre le scan périodique et `/notify` (corrige 10) ;
   - purge des membres absents au démarrage, avec son test dédié (corrige 11) ;
   - lecture stricte de `match_status` et échappement LIKE (corrige 14).
2. **Basculer les agrégats sur `QueryEngine`** dans **#14 D2** et **#15 D3** : `search3`, `getArtists` et `getAlbumList*` sont lus dans l'index et dédoublonnés par `entry_key`. Les accès par ID composé restent acheminés au membre propriétaire. Le code de fusion JSON multi-membres (`merge_search3`, `merge_artists`, `merge_album_list`) est retiré, ce qui fait disparaître 5, 6 et 7. `rewrite_ids` omet tout élément dont l'ID est hors schéma (corrige 8).
3. **Rouvrir J1/J2** tant que 1 et 2 ne sont pas livrés : le critère « réconciliation MBID » de J1 et le dédoublonnage côté client de J2 ne sont pas remplis aujourd'hui.

Justification par les arbitrages tranchés : §2.1 (index pré-calculé en v1, hybride en v2) et §4.5 (moteur v1 = index seul). Le cluster fermé et petit rend acceptable une fraîcheur bornée par le scan et `/notify`, ce que B4 a justement livré pour cela. Invariants §5 (« pivot MBID prioritaire », « l'index est un cache ») et §4 (« son absence réduit la requête, ne la fait pas tomber ») ne sont tenables qu'avec l'index comme chemin de lecture des agrégats.

### Mesure conservatoire, hors de cet ADR mais bloquante
- **Constat 15 (credentials du compte de service dans la 302)** : à transmettre à l'auditeur sécurité (`auditeur-securite.md`) pour une issue de sévérité élevée. **Recommandation architecte** : tant qu'aucun vérifieur `subnetToken` n'existe côté membre (ce qui supposerait de toucher aux membres et est donc exclu par « surcouche sans fork »), le mode `direct` doit **se replier sur le relais** ou être refusé au chargement du manifeste. L'arbitrage §2.4 (« 302 signée par défaut ») a été **révisé par revue humaine le 2026-12-13** : **relais par défaut en v1** ; le mode `direct` (302) est refusé au chargement du manifeste tant qu'aucun vérifieur de jeton n'existe côté membre (voir #18 E1 et l'issue sécurité #58 SEC-N5). Le mode 302 signée reste réservé à un ADR dédié pour J3, le jour où un membre saura vérifier le jeton HMAC.

### Arbitrages à régulariser (NOUVEAU, à valider)
- **Tranché (mainteneur, 2026-12-13)** : SeaORM devient la couche d'accès aux données normative, à la place de sqlx en accès direct. Voir **ADR 0004**, qui fixe aussi la stratégie d'évolution du schéma (encore à valider). Ce choix est nécessaire avant d'implémenter les colonnes de l'ADR 0002, car le DDL `IF NOT EXISTS` ne fait pas évoluer un schéma existant.
- **RÉSOLU (revue humaine, 2026-12-13)** : `0001-schema-index-global-sqlite.md` a été renommé **`0001b-schema-index-global-sqlite.md`** ; la collision de numéros est levée et l'ADR 0002 a été accepté (0001b passe à « Remplacé par 0002 » pour les points listés).
- **RÉSOLU (revue humaine, 2026-12-13)** — stabilité de l'ID exposé : on **conserve `membre.idLocal`** (invariant §1 inchangé, provenance lisible). Les clients (Symfonium, Feishin) mettent en cache les IDs : la documentation devra indiquer qu'une réindexation d'un membre invalide les caches (favoris, playlists locales) et qu'il faut resynchroniser. Aucun changement de schéma.

## Conséquences

- **Positives** :
  - le client voit un album présent sur deux membres une seule fois, avec un ID exposé ;
  - `search3` répond même si un membre est lent ou tombe entre deux pings ;
  - un scan interrompu ne vide plus l'index ;
  - les invariants §4 et §5 deviennent testables par des tests dédiés : membre en panne pendant `search3`, scan interrompu, membre retiré du manifeste, scans concurrents ;
  - C3, C4 et E4 trouvent leur support (vue globale par `entry_key`).
- **Négatives** :
  - J1/J2 sont rouverts ;
  - le chemin de lecture des agrégats est réécrit ;
  - la fraîcheur des agrégats dépend du scan et de `/notify` (assumé par §2.1) ;
  - certains champs riches renvoyés par le membre (genres, durées, `starred`…) ne sont pas dans l'index tant que le scan ne les collecte pas. En revanche, `getAlbum` et `getArtist` restent complets puisqu'ils sont acheminés au membre.
- **Tests à exiger dans les PR C1/C2/D2/D3** :
  - `getArtists` à 2 membres ;
  - même MBID sur 2 membres → 1 entrée en `search3` ;
  - membre qui renvoie une 500 pendant `search3` → réponse partielle `ok` ;
  - scan interrompu → index du membre inchangé ;
  - `/notify` pendant un scan périodique → un seul scan effectif ;
  - membre retiré du manifeste → entrées purgées au démarrage.

### Vérifications explicites du rôle
- *Viole un invariant ?* Non. L'option rétablit §4 (dégradation partielle) et §5 (pivot MBID, orphelines), aujourd'hui non tenus. `allowNested` n'est pas touché, les IDs exposés restent `membre.idLocal`, et `entry_key` reste interne.
- *Alourdit la v1 ?* Non au sens de l'arbitrage : c'est la v1 telle qu'elle est définie. Elle **retire** du code (fusion JSON multi-membres) et réutilise `QueryEngine`, qui existe déjà.
- *Couplage hors spec ?* Non. L'index n'est alimenté que par `getAlbumList2` et `getAlbum` (noyau 1.13+). Les accès par ID n'utilisent que des endpoints standard.
- *Nouvel arbitrage ?* Une régularisation marquée « NOUVEAU, à valider » (numérotation ADR) ; le choix de stack SeaORM est tranché par le mainteneur (ADR 0004) ; plus une question ouverte renvoyée à un humain (stabilité de l'ID exposé). La révision de §2.4 (302 signée) est signalée mais renvoyée à un ADR J3 dédié.

## Alternatives écartées
- **Option 2 (fan-out entériné)** : révise un arbitrage tranché sans cas d'usage qui le justifie, déplace la réconciliation MBID dans une fusion JSON à chaque requête, et rend la disponibilité dépendante du membre le plus lent.
- **Option 3 (hybride immédiat)** : c'est le mode v2 de §2.1, il alourdit la v1 avec deux chemins de lecture.
- **Statu quo (déclarer J1/J2 terminés)** : la réconciliation MBID n'atteint pas le client, `getArtists` perd les membres au-delà du premier, un scan interrompu vide l'index et un membre en panne fait tomber les recherches.
