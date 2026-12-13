# ADR 0001b — Schéma SQL de l'index global (brique 4)

- **Statut** : Remplacé par l'ADR 0002 (accepté par revue humaine le 2026-12-13) pour les points listés en §Décision de l'ADR 0002. Renommé 0001b le 2026-12-13 pour lever la collision de numérotation avec `0001-convention-ids-composes.md`.
- **Date** : 2026-12-06
- **Rôle** : Architecte (`docs/ai/agents/architecte.md`) — sortie Markdown uniquement, aucun code ni migration SQL écrit ici.
- **Périmètre** : `src/index/store.rs` (schéma actuel : table unique `index_entries`, PK `(member, local_id)`, index sur `mbid`, lignes 26-43), consommé par `src/query/engine.rs` et alimenté par `src/index/scan.rs`.

## Contexte

Question de conception reformulée : **quel schéma SQL doit porter l'index global pré-calculé en v1**, sachant que le schéma actuel (une table `index_entries` : `mbid` nullable, `member`, `local_id`, `title`, `artist`, `album`, `year`, `match_status`, PK `(member, local_id)`, index sur `mbid`) doit satisfaire les invariants de `docs/ai/invariants.md`, notamment :

- §1 stabilité de l'ID d'une entrée entre deux scans tant que le MBID ne change pas ;
- §5 « pas d'entrées orphelines persistantes après départ d'un membre » (contrôle : test dédié) et « l'index est un cache, pas une source de vérité » (divergence → rescan en faveur du membre) ;
- §5 pivot MBID prioritaire, fallback heuristique titre/artiste/année tracé comme dégradé.

Constats sur le schéma actuel (fichier:ligne) :

1. **Purge des orphelines impossible** : aucune colonne de cycle de scan (`scanned_at`, génération) et aucune opération de suppression par membre dans `IndexStore` (`src/index/store.rs:45-134` : seulement `upsert`, `find_by_mbid`, `find_by_composed`, `search`). Un membre qui quitte le manifeste laisse ses entrées persister → **invariant §5 non réalisable** avec ce schéma.
2. **`match_status` non contraint** : colonne TEXT sans CHECK, et `row_to_entry` mappe toute valeur inconnue sur `WeakMatch` (`src/index/store.rs:114-118`) → une valeur corrompue devient silencieusement « match faible » au lieu d'être rejetée.
3. **Fallback heuristique sans index** : la recherche par titre/artiste/année (réconciliation sans MBID, invariant §5) retombe en full scan ; idem pour `search` (`LIKE '%…%'`, `src/index/store.rs:90-105`) qui n'a pas non plus d'index FTS en v1.
4. **Concurrence SQLite** : l'URL d'exemple (`config.example.toml:9`, `sqlite://subnet.db?mode=rwc`) n'active ni WAL ni busy_timeout ; les scans périodiques (`app.rs:60-72`) et les resans déclenchés par `/notify` (`app.rs:74-83`) peuvent écrire en parallèle → `SQLITE_BUSY`.
5. **Wildcards LIKE non échappés** : `format!("%{query}%")` (`src/index/store.rs:86`) laisse `%`/`_` de l'utilisateur agir comme jokers.
6. **Dédup MBID incomplet côté moteur** : `QueryEngine::search3` déduplique artists/albums mais renvoie tous les morceaux, y compris les doublons de même MBID, alors que son commentaire annonce « dédoublonne par MBID » (`src/query/engine.rs:30-44`).
7. **Points sains à conserver** : PK `(member, local_id)` respecte la stabilité d'ID (§1) ; `member` et `local_id` stockés en colonnes séparées avec reconstruction en newtypes (`row_to_entry`, `store.rs:120-132`) → pas d'ID « nu » sérialisé dans la base (§1) ; toutes les requêtes sont bindées (params `?`) → pas d'injection SQL ; `mbid` indexé pour le pivot.

## Options

### Option A — Table unique enrichie (recommandée)
Garder une seule table `index_entries` et ajouter : colonnes `scanned_at` (timestamp du scan) et `scan_id` (identifiant de génération de scan) ; index composite `(artist, album, title, year)` pour le fallback heuristique ; contrainte CHECK sur `match_status` ; purge au chargement (suppression des entrées dont `member` n'est pas dans le manifeste courant, et des entrées non rafraîchies d'une génération à l'autre) ; activation de WAL + busy_timeout à la connexion (pas dans l'URL) ; échappement des jokers LIKE dans `search`.

- **Avantages** : coût minime (une table), purge des orphelines enfin possible (invariant §5 testable), perfs du fallback heuristique, robustesse (CHECK), pas de jointure.
- **Coûts** : deux colonnes de plus par entrée, une étape de purge au boot, une migration douce (ajout de colonnes).
- **Impact invariants** : aucun violé ; rend §5 réalisable. §1 inchangé (PK identique).
- **Risque v1** : très faible.

### Option B — Schéma normalisé à trois tables
`members` (état du cluster persisté, FK), `index_entries` (FK vers `members`), `mbid_map` (mbid → entrée canonique pour la réconciliation explicite).

- **Avantages** : purge et dédup MBID propres par construction, fraîcheur par membre traçable.
- **Coûts** : jointures sur le chemin de lecture, migration plus lourde, duplication registre (mémoire + DB).
- **Impact invariants** : aucun violé, mais alourdit la v1.
- **Risque v1** : régression sur la simplicité ; à réserver à la v2 (fan-out + merge).

### Option C — Table `index_entries` + table `scan_runs`
`index_entries` inchangée + `scan_runs(id, member, started_at, finished_at, entries_count, status)` ; purge par génération (entrées non touchées par le dernier scan d'un membre vivant, ou d'un membre absent du manifeste).

- **Avantages** : traçabilité des scans, purge ciblée sans toucher la PK.
- **Coûts** : deux écritures par scan, logique de purge plus complexe qu'en A.
- **Impact invariants** : §5 réalisable. **Risque v1** : faible mais plus de code que A.

### Option D — Statu quo + documentation des limites
- **Avantages** : zéro coût immédiat.
- **Coûts** : invariant §5 non adressable (orphelines persistantes), full scans, `SQLITE_BUSY` possibles.
- **Écartée** : viole en pratique l'invariant §5 (pas de mécanisme de purge, donc pas de test dédié possible).

## Décision

**Option A** : table unique `index_entries` enrichie des colonnes de cycle de scan (`scanned_at`, `scan_id`), purge au chargement du manifeste (membres absents → suppression de leurs entrées ; entrées non rafraîchies → supprimées), index composite `(artist, album, title, year)`, CHECK sur `match_status`, WAL + busy_timeout à la connexion, jokers LIKE échappés.

Justification par rapport aux arbitrages tranchés (`docs/ai/architecture.md` §2) : l'index global pré-calculé en v1 suppose un cluster fermé de petite taille → une table suffit, la normalisation (B) est un coût de v2. L'invariant §5 (« index = cache, pas de source de vérité », « pas d'orphelines persistantes ») rend la purge au chargement non négociable. La PK `(member, local_id)` est conservée telle quelle : elle réalise déjà la stabilité d'ID (§1) et la provenance (pas d'ID nu en base).

## Conséquences

- **Positives** : invariant §5 enfin testable (test dédié : retirer un membre du manifeste → ses entrées disparaissent au boot) ; fallback heuristique et `search` passent de full scan à index composite ; `CHECK` + mapping strict de `match_status` → rejet explicite au lieu de dégradation silencieuse ; WAL → scans périodiques et `/notify` ne se bloquent plus mutuellement ; LIKE échappé → comportement de recherche prévisible.
- **Négatives** : migration douce à prévoir (ajout de colonnes sur une table existante) ; la purge au boot suppose le manifeste courant comme référence — cohérent avec « l'index est un cache » (§5).
- **Vérifications explicites du rôle** :
  - Viole-t-elle un invariant ? Non. Le schéma actuel viole §5 en pratique (pas de purge possible) ; la proposition le répare.
  - Alourdit-elle la v1 ? Non : une table, deux colonnes, deux index, une étape au boot.
  - Couplage aux détails d'implémentation d'un membre ? Non : uniquement la spec OpenSubsonic (MBID, IDs natifs Subsonic, métadonnées titre/artiste/album/année).
  - Nouvel arbitrage ? Non : la purge découle de l'invariant §5 existant. Aucun marquage « NOUVEAU, à valider » requis.

## Alternatives écartées

- **B (normalisation 3 tables)** : écartée en v1 — alourdit la v1 sans bénéfice pour un cluster fermé de petite taille ; à réévaluer en v2 avec le fan-out.
- **C (`scan_runs`)** : écartée — la purge par génération est plus complexe qu'une purge au chargement pour un bénéfice de traçabilité non requis en v1 (les logs `tracing` suffisent).
- **D (statu quo)** : écartée — invariant §5 non réalisable, full scans, risques `SQLITE_BUSY`.
