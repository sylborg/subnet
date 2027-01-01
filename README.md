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
2. Copier `config.example.toml` en `config.toml` (gitignoré) et renseigner :
   - au moins un `[[users]]` (utilisateur du Hub : `password` pour l'auth
     token legacy `u`/`s`/`t`, ou `api_key` OpenSubsonic) — la facade exige une
     authentification valide sur **tous** les `/rest/*` (sinon 401, code 40) ;
   - `manifest_hmac_secret` : secret HMAC (≥ 16 octets hex, `openssl rand -hex 32`)
     pour signer/vérifier le manifeste de cluster.
   <!-- source: config.example.toml -->
   **Ne jamais committer cette config réelle** : `config.toml` et
   `*.local.toml` sont gitignorés ; seuls les fichiers `*.example.toml`
   (placeholders) sont publiés.
   <!-- source: .gitignore -->
3. Déclarer les membres dans le **manifeste de cluster signé** (JSON versionné
   v1, HMAC-SHA256 — issue #5) : copier `manifest.example.json`, renseigner
   `url`, `transport` (`"direct"` → 302 signée vers le membre ; `"relay"` →
   flux relayé via le Hub, ex. NAT) et `contact` de chaque membre, puis signer :
   ```bash
   cargo run --bin subnet -- --config config.toml manifest sign \
       --input manifest.example.json --output manifest.json
   # vérifier à tout moment : subnet manifest verify --path manifest.json
   ```
   **Aucun credential en clair dans le dépôt** : chaque membre référence une
   variable d'environnement (`"credential": {"type": "api_key", "env":
   "SUBNET_MEMBER_NAVIDROME_MAISON_API_KEY"}` — `api_key` pour un membre
   OpenSubsonic, `password` pour un Subsonic pur), résolue au chargement.
   `manifest.json` (signé, contient les vraies URL) est gitignoré ; seul
   `manifest.example.json` (placeholders `env:`) est publié.
   Au démarrage, le Hub charge le manifeste, **vérifie sa signature HMAC**
   (comparaison en temps constant) et le rejette intégralement si elle est
   invalide, puis valide le schéma (version, champs inconnus, règles de domaine).
   <!-- source: src/registry/manifest.rs, manifest.example.json, .gitignore -->
4. Fournir les credentials des comptes de service via l'environnement, ex. :
   ```bash
   export SUBNET_MEMBER_NAVIDROME_MAISON_API_KEY="..."
   ```
5. `cargo run -- --config config.toml` : la facade OpenSubsonic écoute sur
   `listen_addr` (ex. `0.0.0.0:4533`).
4. Connecter un client Subsonic existant (Symfonium, Feishin, Ultrasonic,
   DSub…) **sans modification** à l'adresse du Hub : `search3`, `getArtists`,
   `getAlbumList*`, `getAlbum`, `getCoverArt`, `stream`/`download` (formes
   `.view` comprises), `getRandomSongs`, `getArtistInfo2`, `getTopSongs`,
   `getVideos`, `getVideoInfo`, `getCaptions` sont servis, avec des IDs composés
   `<membre>.<idLocal>` en retour ; `getMusicFolders`, `getPlaylists`,
   `getGenres`, `scrobble` répondent localement (compat clients).
   `getPlaylists` réunit les playlists de tous les membres ; seules celles de
   la bibliothèque de rattachement sont modifiables. L'application Subsonic
   officielle (`c=android`) reçoit des ids numériques (ADR 0007).
   Les réponses sont en XML (défaut de l'API Subsonic) ou en JSON avec
   `f=json` ; `getIndexes`, `getMusicDirectory` et `search2` servent les
   clients sans ID3 (application Subsonic officielle).
   <!-- source: src/facade/router.rs, src/facade/proxy.rs, src/facade/xml.rs -->

### Compatibilité des serveurs membres

| Serveur membre | Authentification | Capacités utilisées |
|---|---|---|
| OpenSubsonic (Navidrome, Gonic récent, Airsonic-Advanced, serveur OpenSubsonic…) | `api_key` | Extensions découvertes via `getOpenSubsonicExtensions` |
| Subsonic pur ≥ 1.13 | token legacy `u`/`s`/`t` (pas d'`api_key`) | noyau Subsonic 1.13+ uniquement |

Comportement attendu avec un membre Subsonic pur : <!-- source: src/registry/health.rs:44,53 -->

- `getOpenSubsonicExtensions` absent/refusé → le Hub se restreint au **noyau
  Subsonic 1.13+** et ne tente aucun appel hors noyau (vérifié par tests via un
  stub qui trace les endpoints appelés) ;
- l'index global se remplit par le **fallback heuristique** (titre/artiste/année, et durée pour les morceaux),
  entrées tracées « mode dégradé » (`MatchStatus::Heuristic`) ;
  <!-- source: src/index/scan.rs:61 -->
- `stream` : redirection 302 signée (auth du compte de service + jeton HMAC
  court) vers le membre, repli relais si `transport = "relay"`.
  <!-- source: src/stream/router.rs:65 -->

### Valider sans serveur réel (CI / test manuel)

Un **stub Subsonic 1.13 pur** est fourni — `cargo run -p subnet-stub --bin subsonic_stub --
--listen 127.0.0.1:4599 --password stub-password`, puis un manifeste signé
pointant dessus (`id = "stub"`, `url = "http://127.0.0.1:4599"`,
`credential = {"type": "password", "env": "SUBNET_MEMBER_STUB_PASSWORD"}` avec
`export SUBNET_MEMBER_STUB_PASSWORD=stub-password`).
<!-- source: test-utils/src/lib.rs, test-utils/src/bin/subsonic_stub.rs, manifest.example.json -->
Tests d'intégration : `cargo test --test main` (une suite : `cargo test --test main a5_subsonic_member`).

### Valider contre un vrai serveur (hors CI)

Critère : **scan complet < 15 min pour ~10k titres**, puis lecture depuis un
vrai client. Tout se fait en local ; la config réelle (`config.toml`) reste
gitignorée et n'est jamais publiée — ne partager que la durée et le nombre
d'entrées, pas le fichier.

```bash
# 1. Config locale (gitignorée) : copier l'exemple, renseigner manifest_hmac_secret.
#    Manifeste signé (gitignoré) : copier manifest.example.json, renseigner
#    l'URL réelle + transport = "relay" recommandé (le serveur n'est alors
#    contacté qu'en sortie par le Hub, aucune exposition entrante), signer,
#    et fournir le credential du compte de service via l'environnement.
cp config.example.toml config.toml
cp manifest.example.json manifest.unsigned.json   # éditer url/transport/id
cargo run --bin subnet -- --config config.toml manifest sign \
    --input manifest.unsigned.json --output manifest.json
export SUBNET_MEMBER_NAS_PASSWORD="..."            # credential du compte de service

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

### Démo docker compose en une commande (F3)

**Hub + 2 Navidrome de démo, fonctionnels de bout en bout** :

```bash
cd demo && docker compose up --build -d     # parcours de test : demo/README.md
```

## Administrer les bibliothèques et les comptes

La page `/admin` (ADR `docs/adr/0009`) liste les bibliothèques et permet de les
désactiver (morceaux masqués, index gardé), de les réactiver ou de les supprimer
(retrait du manifeste et purge de l'index).
La bibliothèque de rattachement d'un utilisateur et la dernière active sont
protégées.

Mise en service :

1. Poser `admin = true` sur un `[[users]]` qui a un `password`. Sans cela,
   `/admin` répond 404.
2. Mettre le manifeste là où le service peut l'écrire, puis pointer
   `manifest_path` dessus :
   ```bash
   sudo install -m 600 -o subnet -g subnet /etc/subnet/manifest.json /var/lib/subnet/manifest.json
   ```
3. Redémarrer le service.

La connexion se fait par une page dédiée ; la session dure 8 h et un redémarrage
la ferme. N'exposer `/admin` qu'en HTTPS : le mot de passe transite dans le
formulaire et le cookie est `Secure`. Une pastille donne l'état de chaque
bibliothèque : verte (active), orange (dégradée : Subsonic sans extensions
OpenSubsonic), grise (désactivée), rouge (injoignable).
Chaque bibliothèque indique les utilisateurs qui y sont rattachés (et leur nom de
compte sur celle-ci, s'il diffère). `mediatheque_url` (facultatif) ajoute en tête de page un
lien vers une médiathèque web.

La page ajoute aussi une bibliothèque, change son accès et gère les comptes (ADR
`docs/adr/0014`), sans redémarrage. Elle redemande à chaque fois le mot de passe de
l'administrateur et essaie la connexion avant d'enregistrer.

Ces comptes et ces accès sont **chiffrés** (ChaCha20-Poly1305) dans
`manifest.comptes`, à côté du manifeste. Sans clé, cette partie de la page reste
fermée : rien n'est jamais écrit en clair.

**Choisis toi-même la clé** : une phrase d'au moins 20 caractères, plutôt six mots
sans rapport entre eux, gardée dans un gestionnaire de mots de passe. systemd (250 ou
plus) la conserve chiffrée et ne la remet qu'au service. La commande la demande sans
l'afficher ni la laisser dans l'historique :

```bash
systemd-ask-password -n "Clé des comptes :" \
  | sudo systemd-creds encrypt --name=comptes - /etc/subnet/comptes.cred
```

Les mots de passe de `config.toml` suivent le même chemin, un fichier par compte :

```bash
systemd-ask-password -n "Mot de passe d'alice :" \
  | sudo systemd-creds encrypt --name=alice - /etc/subnet/alice.cred
sudo systemctl edit subnet
#   [Service]
#   LoadCredentialEncrypted=comptes:/etc/subnet/comptes.cred
#   LoadCredentialEncrypted=alice:/etc/subnet/alice.cred
```

```toml
# config.toml ; accounts_key_file se place avant les sections [[users]]
accounts_key_file = "/run/credentials/subnet.service/comptes"

[[users]]
name = "alice"
password = { file = "/run/credentials/subnet.service/alice" }
```

Redémarrer le service. Ces fichiers n'existent que pendant qu'il tourne : les commandes
`subnet` se lancent alors service démarré, avec `sudo -u subnet`. Les accès aux
bibliothèques encore donnés par l'environnement passent dans le fichier chiffré en
les ressaisissant dans `/admin` (« Changer l'accès », « Changer le rattachement ») ;
leurs variables, et le `home_credential` du compte, peuvent ensuite être retirés.

Sauvegarder `manifest.comptes` avec le manifeste, mais **la clé ailleurs** : les
fichiers `.cred` ne s'ouvrent que sur cette machine. Clé perdue : supprimer
`manifest.comptes`, retirer les bibliothèques ajoutées ici
(`subnet members remove`), puis tout ressaisir.

Le chiffrement protège les fichiers, leurs copies et leurs sauvegardes, pas une machine
déjà compromise : le service doit connaître les mots de passe pour répondre aux
applications Subsonic.

Pour un compte de `config.toml`, seul le rattachement se change ici ; le nom, le mot
de passe et le rôle restent dans ce fichier. Le rattachement choisi dans la page
l'emporte alors sur `home_member`, `home_user` et `home_credential`, même après un
redémarrage. Les favoris, notes et playlists déjà enregistrés restent sur l'ancienne
bibliothèque.
<!-- source: src/facade/admin.rs, src/facade/admin/manage.rs, src/admin.rs, src/accounts.rs -->

## Rapatrier un album

`subnet fetch` copie un album d'un autre membre dans ta bibliothèque
(ADR `docs/adr/0008`). La machine qui lance la commande doit avoir accès en
écriture à ton dossier de musique, et le compte de service du membre source le
droit de téléchargement.

```bash
subnet fetch "drukqs" --home maison --dest /mnt/musique          # trouver l'id
subnet fetch ami.al-42 --home maison --dest /mnt/musique         # aperçu
subnet fetch ami.al-42 --home maison --dest /mnt/musique --apply # copie
```

Les fichiers sont rangés sous `artiste/album/`. Rien n'est écrasé. Lance ensuite
un scan de ton serveur, puis `subnet rescan maison`.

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

