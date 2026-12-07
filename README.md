# Subnet

**Surcouche de fédération pour serveurs Subsonic/OpenSubsonic** : Subnet agrège plusieurs bibliothèques musicales auto-hébergées (ex. Navidrome, Gonic, Airsonic-Advanced) en un **cluster familial ou amical**, exposé comme une **unique API OpenSubsonic**. Tous les clients Subsonic existants (Symfonium, Feishin, Ultrasonic, DSub…) s'y connectent sans modification.

> Nom : **Sub**sonic + **net**work, un sous-réseau de serveurs de streaming.

## Principe

- Les membres du cluster sont des serveurs **OpenSubsonic** ordinaires ; Subnet est à la fois un **client OpenSubsonic** vers chaque membre et un **serveur OpenSubsonic** pour les applications finales.
- Un **index global pré-calculé**, réconcilié par `musicBrainzId`, unifie les catalogues.
- Un **manifeste de cluster signé** déclare les membres, leurs capacités (découvertes via `getOpenSubsonicExtensions`) et leur joignabilité.
- Le **flux audio** passe par redirection 302 signée (membre joignable) ou par relais (membre derrière NAT), décidé dynamiquement.
- Les **permissions sont réifiérées** : chaque membre expose un compte de service au périmètre réduit et reste maître de ce qu'il partage.

```mermaid
flowchart LR
    C["Clients Subsonic/OpenSubsonic"] --> API
    subgraph Hub ["Subnet (agrégateur)"]
        API["Facade OpenSubsonic"]
        REG["Registre + manifeste signé"]
        IDX["Index global (pivot MBID)"]
        FAN["Moteur de requêtes"]
        ROUTE["Routeur de flux (302 signée / relais)"]
    end
    subgraph M ["Membres"]
        M1["Navidrome"]
        M2["Gonic"]
        M3["Airsonic-Adv."]
    end
    REG --> FAN
    IDX --> FAN
    API --> FAN --> M1 & M2 & M3
    API --> ROUTE --> M1 & M2 & M3
    REG -. "ping / capacités" .-> M1 & M2 & M3
```

## Démarrage & compatibilité

### Démarrer avec un premier membre

La procédure est identique quel que soit le serveur membre — Navidrome,
Gonic, Airsonic-Advanced, ou un Subsonic « pur » existant :

1. Créer côté serveur un **compte de service** dédié à périmètre réduit
   (ex. `subnet`) — jamais les credentials des utilisateurs finaux.
2. Copier un fichier d'exemple en `config.toml` et renseigner :
   - au moins un `[[users]]` (utilisateur du Hub : `password` pour l'auth
     token legacy `u`/`s`/`t`, ou `api_key` OpenSubsonic) — la facade exige une
     authentification valide sur **tous** les `/rest/*` (sinon 401, code 40) ;
   - pour chaque `[[members]]`, l'`url` du serveur et les credentials du compte
     de service : `config.example.toml` pour un membre OpenSubsonic,
     `config.subsonic.example.toml` pour un Subsonic pur.
   `transport = "direct"` → redirection 302 signée vers
   le membre ; `"relay"` → flux relayé via le Hub (membre derrière NAT).
   <!-- source: config.example.toml, config.subsonic.example.toml -->
   **Ne jamais committer cette config réelle** : elle contient l'URL du serveur
   et le secret du compte de service. `config.toml` et `*.local.toml` sont
   gitignorés ; seuls les fichiers `*.example.toml` (placeholders) sont publiés.
   <!-- source: .gitignore -->
3. `cargo run -- --config config.toml` : la facade OpenSubsonic écoute sur
   `listen_addr` (ex. `0.0.0.0:4533`).
4. Connecter un client Subsonic existant (Symfonium, Feishin, Ultrasonic,
   DSub…) **sans modification** à l'adresse du Hub : `search3`, `getArtists`,
   `getAlbumList*`, `getAlbum`, `getCoverArt`, `stream` sont acheminés vers le
   membre, avec des IDs composés `<membre>.<idLocal>` en retour.
   <!-- source: src/facade/router.rs:28-55, src/facade/proxy.rs -->

### Compatibilité des serveurs membres

| Serveur membre | Authentification | Capacités utilisées |
|---|---|---|
| OpenSubsonic (Navidrome, Gonic récent, Airsonic-Advanced, serveur OpenSubsonic…) | `api_key` | Extensions découvertes via `getOpenSubsonicExtensions` |
| Subsonic pur ≥ 1.13 | token legacy `u`/`s`/`t` (pas d'`api_key`) | noyau Subsonic 1.13+ uniquement |

Comportement attendu avec un membre Subsonic pur : <!-- source: src/registry/health.rs:44,53 -->

- `getOpenSubsonicExtensions` absent/refusé → le Hub se restreint au **noyau
  Subsonic 1.13+** et ne tente aucun appel hors noyau (vérifié par tests via un
  stub qui trace les endpoints appelés) ;
- l'index global se remplit par le **fallback heuristique** (titre/artiste/année),
  entrées tracées « mode dégradé » (`MatchStatus::Heuristic`) ;
  <!-- source: src/index/scan.rs:61 -->
- `stream` : redirection 302 signée (auth du compte de service + jeton HMAC
  court) vers le membre, repli relais si `transport = "relay"`.
  <!-- source: src/stream/router.rs:65 -->

### Valider sans serveur réel (CI / test manuel)

Un **stub Subsonic 1.13 pur** est fourni — `cargo run --bin subsonic_stub --
--listen 127.0.0.1:4599 --password stub-password`, puis config du Hub pointant
dessus (`id = "stub"`, `url = "http://127.0.0.1:4599"`, `password = "stub-password"`).
<!-- source: src/subsonic_stub.rs:541, src/bin/subsonic_stub.rs -->
Tests d'intégration : `cargo test --test a5_subsonic_member`.

### Valider contre un vrai serveur (hors CI)

Critère : **scan complet < 15 min pour ~10k titres**, puis lecture depuis un
vrai client. Tout se fait en local ; la config réelle (`config.toml`) reste
gitignorée et n'est jamais publiée — ne partager que la durée et le nombre
d'entrées, pas le fichier.

```bash
# 1. Config locale (gitignorée) : copier l'exemple et renseigner l'URL réelle
#    du serveur + les credentials du compte de service. transport = "relay"
#    recommandé : le serveur n'est alors contacté qu'en sortie par le Hub,
#    aucune exposition entrante.
cp config.example.toml config.toml   # puis éditer url + credentials

# 2. Build release (perfs réalistes).
cargo build --release

# 3. Scan chronométré (le Hub appelle le membre en sortie : getArtists →
#    getArtist → getAlbum → morceaux).
./target/release/subnet scan --config config.toml
# → affiche « scan terminé en 12m34.0s » + entrées par membre/statut.

# 4. Cohérence : le nombre d'entrées doit égaler le nombre de morceaux du membre.
sqlite3 subnet.db 'select match_status, count(*) from index_entries group by 1;'

# 5. Lecture depuis un vrai client (Symfonium, Feishin, DSub…) sans modification :
./target/release/subnet --config config.toml    # facade sur listen_addr
# → connecter le client au Hub, chercher un morceau, le lire
#   (stream relayé via le Hub si transport = "relay", 302 signée sinon).

# 6. Validation automatisée de la facade (ping, search3, getAlbumList2,
#    stream 200/206, getCoverArt) — aucun secret requis :
./scripts/validate-nas.sh http://<adresse-du-hub>:4533
```

<!-- source: src/main.rs (sous-commande `scan`), src/index/scan.rs -->

## Qualité du code (CI + SonarCloud)

Le dépôt est **public** : les mesures de qualité tournent gratuitement sur
**GitHub Actions** et **SonarCloud** (plan Free, analyse Rust incluse).

[![Quality Gate](https://sonarcloud.io/api/project_badges/quality_gate.svg?project=sylborg_subnet)](https://sonarcloud.io/summary/overall?id=sylborg_subnet)
[![Coverage](https://sonarcloud.io/api/project_badges/measure.svg?project=sylborg_subnet&metric=coverage)](https://sonarcloud.io/summary/overall?id=sylborg_subnet)

| Outil | Mesure | Où |
|---|---|---|
| `cargo fmt --check` | formatage | CI `fmt` |
| `cargo clippy --all-targets -- -D warnings` | lint | CI `clippy` |
| `cargo test --all-targets` | tests (stub Subsonic local, **aucun accès réseau externe**) | CI `test` |
| `cargo audit` | vulnérabilités (base RustSec) | CI `audit` |
| `cargo deny check` | licences (allow-list, copyleft fort exclu), crates yanked, sources, wildcards | CI `deny`, config `deny.toml` |
| `cargo llvm-cov` | couverture LCOV | CI `coverage` + remontée SonarCloud |
| **SonarCloud** (`cargo sonar-scanner`) | bugs, code smells, vulnérabilités, dette technique, couverture, quality gate | workflow `.github/workflows/sonar.yml` |

En local, la même batterie qu'en CI (cf. `AGENTS.md`) :

```bash
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test && cargo audit
cargo deny check        # si cargo-deny est installé
cargo llvm-cov --lcov --output-path lcov.info   # couverture locale
```

### Activer SonarCloud (une fois, côté compte GitHub)

1. Sur [sonarcloud.io](https://sonarcloud.io), lier l'organisation GitHub
   `sylborg` puis importer le dépôt `sylborg/subnet` — la clé projet
   `sylborg_subnet` est déclarée dans `Cargo.toml` (`[package.metadata.sonar]`) ;
2. Créer un token d'analyse (SonarCloud → *My Account → Security*) et
   l'ajouter comme **secret de dépôt** `SONAR_TOKEN`
   (*Settings → Secrets and variables → Actions*) ;
3. Le workflow `.github/workflows/sonar.yml` tourne à chaque push sur
   `main` et à chaque PR : il génère le LCOV (`cargo llvm-cov`) puis lance
   `cargo sonar-scanner -Dsonar.rust.lcov.reportPaths=lcov.info`.
   Le token n'est jamais logué ni commité.

## État

Projet en phase de démarrage (v1, profondeur 1 : un agrégateur, des feuilles). Découpage agile par features et jalons dans les [issues](../../issues).

| Jalon | Objectif |
|---|---|
| J1 | Index global construit et consultable (2 membres, réconciliation MBID) |
| J2 | Un client standard se connecte, navigue et cherche sur tout le cluster |
| J3 | Streaming de bout en bout (302 signée + relais) |
| J4 | Exploitation complète : santé, notify, CLI, packaging |

## Choix d'architecture (résumé)

- **Surcouche, pas de fork** : aucun serveur membre n'est modifié.
- **Pas d'ActivityPub** en v1 : cluster fermé à confiance préétablie ; l'API OpenSubsonic + manifeste suffisent.
- **Contrats récursifs, profondeur 1** : IDs composés avec provenance, manifeste acyclique, profondeur bornée — l'imbrication (`allowNested`) reste désactivée jusqu'à un cas d'usage réel de fédération inter-clusters.

Détails : [ARCHITECTURE.md](docs/ai/architecture.md).

## Avertissement

Subnet cible un usage **privé** (cercle familial/amical). Le partage de fichiers entre tiers sort du cadre de l'exception de copie privée ; chaque opérateur reste responsable du périmètre de partage de son instance.

