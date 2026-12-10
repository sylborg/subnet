# Environnement de test multi-instances (A2)

Issue : [#2 — Environnement de test multi-instances](https://github.com/sylborg/subnet/issues/2)

Lance localement **2 Navidrome + 1 Gonic** hétérogènes avec de petites
bibliothèques de test contenant volontairement les cas limites de la
réconciliation de l'index global.

## Une commande

```bash
./env/up.sh
```

qui enchaîne :

1. génération de la bibliothèque de test dans `env/library/` (via le conteneur
   `library-gen` du compose, ou en local si `ffmpeg` + `python3` sont présents) ;
2. `docker compose up -d` : `navidrome-1`, `navidrome-2`, `gonic` ;
3. provisionnement (`setup_members.sh`) : comptes de service, apiKeys, scans,
   et écriture de `env/hub.config.toml`, `env/manifest.json` (manifeste de
   cluster signé HMAC, issue #5) + `env/members.env`.

Arrêt : `./env/down.sh` (`-v` pour aussi supprimer les volumes et repartir de zéro).

## Topologie

| Membre      | URL                     | Bibliothèque montée                          |
|-------------|-------------------------|-----------------------------------------------|
| navidrome-1 | http://127.0.0.1:4533   | `library/shared/` + `library/nd1/`           |
| navidrome-2 | http://127.0.0.1:4534   | `library/shared/` + `library/nd2/`           |
| gonic       | http://127.0.0.1:4540   | `library/gonic/`                              |

## Cas limites présents dans la bibliothèque

Générés par `env/gen_library.py` (10 MP3 de 2 s, tags ID3v2.4 dont
`TXXX:MusicBrainz Track Id`) :

- **Doublons inter-membres** : `library/shared/` est montée dans les deux
  Navidrome (3 morceaux, mêmes MBID) ; `Common Song A` existe aussi chez Gonic
  (même MBID `1111…1111`) → doublon nd↔gonic.
- **MBID absent** : `No MBID Song` chez nd1, nd2 et gonic (pas de
  `MusicBrainz Track Id`) → fallback heuristique titre/artiste/album.
- **Métadonnées incohérentes** : le MBID `4444…4444` (`Conflicting Title`)
  apparaît chez nd1, nd2 et gonic avec des artiste/titre/année différents ;
  `No MBID Song` a les mêmes titre/artiste chez nd2 et gonic mais des albums
  différents et aucun MBID → appariement heuristique cross-membre à score.

Les MBID sont des UUID fictifs fixes (reproductibilité) ; voir le manifeste
des morceaux en tête de `gen_library.py`.

## Provisionnement

`setup_members.sh` crée sur chaque membre un **compte de service** `subnet`
(périmètre réduit, pas de rôle admin) via l'endpoint Subsonic standard
`createUser` — jamais les credentials des utilisateurs finaux (invariant).
Quand le membre déclare l'extension `apiKeyAuthentication`
(`getOpenSubsonicExtensions`), une apiKey est créée via `createApiKey`.

- Navidrome : premier admin créé au premier boot par `POST /auth/createAdmin`
  (endpoint interne Navidrome, accepté seulement tant qu'aucun utilisateur
  n'existe). C'est de l'outillage de test local : les briques du Hub ne parlent
  que la spec OpenSubsonic.
- Gonic : login `admin/admin` par défaut ; **Gonic ne déclare pas
  `apiKeyAuthentication`** → pas d'apiKey pour ce membre : le manifeste signé
  déclare son credential en `{"type": "password", "env":
  "SUBNET_MEMBER_GONIC_PASSWORD"}` (auth token u/s/t). Aucun credential en
  clair dans le dépôt (issue #5) : `env/members.env` porte les variables
  `SUBNET_MEMBER_*`.

## Fichiers générés (gitignorés)

- `env/library/` : bibliothèque de test (régénérer : `rm -rf env/library && ./env/gen_library.sh`)
- `env/hub.config.toml` : config prête pour le Hub (secrets du Hub, clés aléatoires locales)
- `env/manifest.unsigned.json` + `env/manifest.json` : manifeste de cluster v1
  (corps + enveloppe signée HMAC, issue #5) — les vraies URL des membres, jamais commité
- `env/members.env` : variables `SUBNET_TEST_*` (tests client) et `SUBNET_MEMBER_*`
  (credentials des comptes de service lus au chargement du manifeste signé)

## Utiliser l'environnement

```bash
# Lancer le Hub contre les 3 membres de test (depuis la racine du dépôt)
set -a; . env/members.env; set +a                # credentials SUBNET_MEMBER_*
cargo run -- --config env/hub.config.toml        # facade sur 127.0.0.1:4567

# Tests d'intégration du client contre les vraies instances de test
set -a; . env/members.env; set +a
cargo test --test client_integration -- --ignored
```

## Limites connues

- Le run docker compose n'a pas été exécuté dans l'environnement de rédaction
  de cette PR (pas de daemon docker) ; la génération de la bibliothèque a été
  vérifiée localement (ffmpeg + ffprobe : tags lisibles, dont
  `MusicBrainz Track Id`), ainsi que la syntaxe de tous les scripts.
- Gonic sans `apiKeyAuthentication` : voir ci-dessus.
