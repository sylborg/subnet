# AGENTS.md — Hub de fédération Subsonic

## Projet
Surcouche de fédération au-dessus de l'API OpenSubsonic. Architecture et
invariants : docs/ai/architecture.md et docs/ai/invariants.md (lecture
OBLIGATOIRE avant toute intervention).

## Stack
Rust 2021 edition. axum (HTTP), reqwest (clients membres), **SeaORM** (index,
zéro SQL brut ; `sqlx-sqlite` n'est que le driver embarqué, plus de dépendance
sqlx directe), hmac/sha2 (jetons 302). MSRV: voir Cargo.toml.

## Commandes
- Build : cargo build
- Vérifications : cargo fmt --check && cargo clippy -- -D warnings && cargo test
- Audit dépendances : cargo audit
- Une intervention est terminée seulement si tout passe.
- Dépendances : le Cargo.lock est commité (builds reproductibles) mais son
  contenu vieillit côté crates.io (yanked, advisories RUSTSEC). Le workflow
  `.github/workflows/deps.yml` tourne le 1er de chaque mois sur main :
  `cargo update --workspace` + test + audit + deny, PR groupée `chore/deps-auto`
  si le lock a changé. Ne pas désactiver ce cron ; ne pas non plus épingler
  `=x.y.z` dans Cargo.toml (ça bloquerait les patchs de sécurité).

## Conventions
- IDs composés hub.membre.idLocal : newtypes, jamais de String brutes.
- Pas de couplage aux détails d'implémentation des serveurs membres :
  spec OpenSubsonic uniquement.
- Invariants (manifeste acyclique, allowNested: false en v1,
  pas de retransmission des credentials finaux) : non négociables.

## Rôles d'agents (docs/ai/agents/)
Quand la tâche correspond à un rôle, suis le prompt correspondant :
- architecte.md   → ADR dans docs/adr/, jamais de code
- analyste-cluster.md     → rapports dans docs/reports/
- redacteur-doc.md → PR de doc, sources citées fichier:ligne
- auditeur-securite.md → rapport + issues, jamais de correction

## Permissions
- Écriture uniquement sur une branche agent/<role>/<slug> + PR.
- **Jamais de push sans validation locale explicite de l'utilisateur** : l'agent
  prépare la branche et committe en local, mais ne pousse rien (ni branche, ni
  PR, ni merge) tant que l'utilisateur n'a pas relu et approuvé en local. Le
  push est une action réservée à l'utilisateur.
- Jamais de commit sur main, jamais de push de force, jamais de
  modification de Cargo.lock hors `cargo update` justifiée.
- Interdit : logs de secrets/jetons HMAC, appels réseau vers les membres
  réels hors tests, altération de la spec dans docs/ai/.