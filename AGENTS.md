# AGENTS.md — Hub de fédération Subsonic

## Projet
Surcouche de fédération au-dessus de l'API OpenSubsonic. Architecture et
invariants : docs/ai/architecture.md et docs/ai/invariants.md (lecture
OBLIGATOIRE avant toute intervention).

## Stack
Rust 2021 edition. axum (HTTP), reqwest (clients membres), sqlx (index),
hmac/sha2 (jetons 302). MSRV: voir Cargo.toml.

## Commandes
- Build : cargo build
- Vérifications : cargo fmt --check && cargo clippy -- -D warnings && cargo test
- Audit dépendances : cargo audit
- Une intervention est terminée seulement si tout passe.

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
- Jamais de commit sur main, jamais de push de force, jamais de
  modification de Cargo.lock hors `cargo update` justifiée.
- Interdit : logs de secrets/jetons HMAC, appels réseau vers les membres
  réels hors tests, altération de la spec dans docs/ai/.