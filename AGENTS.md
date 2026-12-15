# AGENTS.md — Hub de fédération Subsonic

## Projet
Surcouche de fédération au-dessus de l'API OpenSubsonic. Architecture et
invariants (lecture OBLIGATOIRE avant toute intervention ; importés
automatiquement par Claude Code) :
@docs/ai/architecture.md
@docs/ai/invariants.md

## Stack
Rust 2021 edition. axum (HTTP), reqwest (clients membres), **SeaORM** (index,
zéro SQL brut ; `sqlx-sqlite` n'est que le driver embarqué, plus de dépendance
sqlx directe), hmac/sha2 (signature du manifeste, jetons de flux). MSRV : `rust-version`
dans Cargo.toml (plancher imposé par les dépendances).

## Commandes
- Build : cargo build
- Vérifications (identiques à la CI) : cargo fmt --check &&
  cargo clippy --all-targets -- -D warnings && cargo test --all-targets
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
- **KISS, DRY, Less is more** : la solution la plus simple qui marche ;
  pas de duplication de logique (factoriser à la deuxième répétition réelle,
  pas par anticipation) ; pas d'abstraction, d'option ni de dépendance
  sans besoin présent. Supprimer vaut mieux qu'ajouter.

## Tests (standard FIRST)
- **Fast** : millisecondes ; stub HTTP local et SQLite en mémoire, jamais
  de `sleep` ni de réseau réel.
- **Independent** : aucun ordre ni état partagé entre tests ; chaque test
  construit ses propres données (pas de fichier/port/base commun).
- **Repeatable** : déterministe partout (CI, local, hors ligne) ; horloge,
  aléa et ports injectés ou fixés.
- **Self-validating** : assertions explicites, verdict pass/fail sans
  lecture de logs.
- **Timely** : écrit avec le code (ou avant) ; tout correctif de bug
  arrive avec le test qui le reproduit.
- Un test = un comportement, nom qui le décrit ; helpers de test partagés
  (DRY) mais assertions lisibles dans le test lui-même.

## Rôles d'agents (docs/ai/agents/)
Quand la tâche correspond à un rôle, suis le prompt correspondant (aussi
déclarés comme sous-agents Claude Code dans .claude/agents/) :
- dev.md          → code + tests sur agent/dev/<slug>
- architecte.md   → ADR dans docs/adr/, jamais de code
- analyste-cluster.md     → rapports dans docs/reports/
- redacteur-doc.md → PR de doc, sources citées fichier:ligne
- auditeur-securite.md → rapport + issues, jamais de correction

## Permissions
- Écriture uniquement sur une branche agent/<role>/<slug> (<role> = nom du
  fichier de rôle, ex. auditeur-securite) ; la PR suit la relecture locale.
- **Jamais de publication sans validation locale explicite de l'utilisateur** :
  l'agent prépare la branche et committe en local, mais ne publie rien (ni
  branche, ni PR, ni issue, ni merge) tant que l'utilisateur n'a pas relu et
  approuvé en local. Le push est une action réservée à l'utilisateur.
- Jamais de commit sur main, jamais de push de force, jamais de
  modification de Cargo.lock hors `cargo update` justifiée.
- Interdit : logs de secrets/jetons HMAC, appels réseau vers les membres
  réels hors tests, altération de la spec dans docs/ai/.