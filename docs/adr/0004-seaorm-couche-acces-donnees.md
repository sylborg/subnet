# ADR 0004 — SeaORM, couche d'accès aux données normative (remplace sqlx en accès direct)

- **Statut** : **Accepté** (décision du mainteneur, 2026-12-13), y compris la stratégie d'évolution du schéma : **option 3b, `sea-orm-migration`** (décision du mainteneur, 2026-12-13).
- **Date** : 2026-12-13
- **Rôle** : Architecte (`docs/ai/agents/architecte.md`). Sortie Markdown uniquement : aucun code, aucune migration.
- **Régularise** : constat 17 de l'ADR 0003 (changement de stack sans ADR, commit `83f0adc`).

## Contexte

`AGENTS.md` (§Stack) désigne **sqlx** comme couche d'accès à l'index. Le commit `83f0adc` (« migration du stockage vers SeaORM, zéro SQL brut ») a remplacé l'accès direct par **SeaORM 2.0** (`Cargo.toml:37` : `sea-orm = "2.0.4"`, features `macros`, `sqlx-sqlite`, `runtime-tokio-rustls`), sans ADR.

État vérifié sur `origin/main` @ `f941775` :
- aucun `sqlx::` direct dans `src/` ni `tests/`. Les seules références sont des options SeaORM qui configurent le pilote (`opt.sqlx_logging`, `map_sqlx_sqlite_opts`, `src/index/store/mod.rs:31, 36, 54`) ;
- les entities SeaORM (`src/index/store/entity/`) sont la source du DDL (`Schema::create_table_from_entity`, `src/index/store/schema.rs`) ;
- sqlx 0.9.1 reste une dépendance **transitive** (pilote de SeaORM, `Cargo.lock`).

Le mainteneur a décidé que SeaORM devient la norme du projet. Cet ADR fixe ce que cela implique, et ce qui reste à trancher.

## Décision

1. **SeaORM est la seule API d'accès aux données du Hub.** Le code applicatif passe par les entities et le query builder SeaORM (`sea_orm`, `sea_query`). Il n'appelle pas `sqlx` directement, et il n'utilise pas les macros `sqlx::query!`, qui exigent une base au build. sqlx reste le **pilote** sous-jacent : sa configuration (pragmas, pool) passe par les points d'extension de SeaORM (`ConnectOptions`, `map_sqlx_sqlite_opts`).
2. **Les entities sont la source de vérité du schéma.** Une table, un index ou une contrainte (y compris les `CHECK` de l'ADR 0002) se déclare dans l'entity ou dans le code de schéma SeaORM qui l'accompagne. On n'écrit pas de DDL à la main dans une chaîne. `execute_unprepared` n'est admis que pour exécuter un statement **construit par sea-query** (comme dans `schema.rs` aujourd'hui) ou un `PRAGMA`.
3. **Évolution du schéma : `sea-orm-migration` (3b), tranché par le mainteneur le 2026-12-13.** `CREATE TABLE IF NOT EXISTS` ne fait jamais évoluer une table existante ; ce sera bloquant dès l'ajout des colonnes de l'ADR 0002 (`kind`, `entry_key`, `member_scans`…). Les migrations sont versionnées et ordonnées via la crate `sea-orm-migration`, appliquées au démarrage.
   - **Note de revue** : ce choix déroge à la recommandation initiale de cet ADR (option 3a, version + reconstruction, moins de dépendances tant que la base n'est que du cache re-dérivable). Le mainteneur a préféré 3b. La règle de bascule inverse reste documentée : si 3a redevient pertinent (base devenue source de vérité non re-dérivable, ex. favoris/playlists Hub ou mapping d'identités persisté de E3), on réévalue ; dans l'autre sens, la règle de 3a (reconstruction + rescan) reste valable comme filet de sécurité.
   - Conséquence pratique : l'issue #57 (C10, versionner le schéma SQLite) est débloquée et s'implémente par `sea-orm-migration`.
4. **Tests** : la base en mémoire (`IndexStore::connect_memory`, une seule connexion) reste le support des tests unitaires de stockage. Le code de test respecte aussi la règle 1 (pas de sqlx direct).

## Conséquences

- **`AGENTS.md` §Stack doit être mis à jour** : remplacer « sqlx (index) » par « SeaORM (index ; pilote sqlx-sqlite) ». L'architecte n'édite que `docs/adr/` : la modification est à faire par le mainteneur ou dans une PR de doc dédiée.
- `docs/ai/` ne mentionne pas sqlx : aucune altération de la spec n'est nécessaire.
- Les ADR 0001 (schéma) et 0002 décrivent des DDL de façon descriptive. Ils restent valables sur le fond, mais leur mise en œuvre se fait par entities SeaORM (contraintes `CHECK` et index composites déclarés via le schéma SeaORM).
- **Dépendances** : SeaORM 2.x apporte un arbre plus large (sea-query, sea-orm-macros…). `cargo audit` et `cargo deny` (workflow `deps.yml`) couvrent cet arbre. Pas d'épinglage `=x.y.z` (règle `AGENTS.md`). Une montée de version **majeure** de SeaORM, qui peut casser les entities, se fait par une PR dédiée, pas par le bump mensuel automatique.
- **Positives** : requêtes typées vérifiées à la compilation sans base au build ; une seule source du schéma ; moins de surface d'erreur SQL (pas de chaînes SQL, jokers LIKE exprimés via le builder, échappement à prévoir quand même, cf. ADR 0002).
- **Négatives** : abstraction supplémentaire sur un schéma très simple ; certaines constructions SQLite (FTS5, envisagé par l'ADR 0002 sur métrique) ne sont pas couvertes par le builder et demanderont un statement explicite, admis par exception documentée dans le code.

### Vérifications explicites du rôle
- *Viole un invariant ?* Non. Le stockage reste conforme à invariants §1 (colonnes `member` et `local_id` séparées, validation avant écriture) et à §5 (index cache).
- *Alourdit la v1 ?* Non : la migration est déjà faite. Ce document trace la règle.
- *Couplage hors spec ?* Non : cela ne concerne que le stockage interne du Hub.
- *Nouvel arbitrage ?* Oui : le choix SeaORM, **tranché par le mainteneur**. La stratégie d'évolution du schéma est également **tranchée (3b, `sea-orm-migration`) par le mainteneur le 2026-12-13**.

## Alternatives écartées
- **Revenir à sqlx en accès direct** (requêtes à la main ou macros `query!`) : écartée par décision du mainteneur. La migration SeaORM est faite et fonctionnelle, et les macros `query!` imposent une base ou un cache hors ligne au build.
- **Coexistence sqlx et SeaORM** : deux façons d'écrire une même requête, deux sources de schéma. Écartée.
- **Diesel** : synchrone (ou diesel-async en complément), changement de stack sans bénéfice pour ce projet. Écartée.
