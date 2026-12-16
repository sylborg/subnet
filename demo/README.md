# Démo docker compose — Hub + 2 Navidrome en une commande

Issue : [#24 — Packaging docker compose (F3)](https://github.com/sylborg/subnet/issues/24)

`docker compose up` lance un **cluster de démo fonctionnel de bout en bout** :
2 Navidrome hétérogènes (bibliothèque de test générée, avec doublons
inter-membres volontaires) + le Hub Subnet qui les agrège en une unique API
OpenSubsonic.

```text
                 ┌────────────┐   relay (v1)   ┌─────────────┐
client Subsonic ─▶│  Hub :4567 │───────────────▶│ navidrome-1 │
   (curl, Feishin…)│  (facade)  │◀──────────────│ navidrome-2 │
                 └────────────┘   index + scan  └─────────────┘
```

## Lancer la démo

```bash
cd demo
docker compose up --build -d
```

Le compose enchaîne : génération de la bibliothèque (`library-gen`,
one-shot) → 2 Navidrome (healthcheck) → provisionnement (`setup`, one-shot :
comptes de service `subnet` + apiKeys, manifeste de cluster signé HMAC, config
du Hub dans `./config/`, gitignoré) → le Hub sur `127.0.0.1:4567`.

Attendre que tout soit vert :

```bash
docker compose ps          # hub = running, setup = exited (0)
docker compose logs hub | tail
```

## Parcours de test

### 1. CLI d'administration du Hub (issue #23)

```bash
# Forcer un scan de tous les membres (sinon scan périodique toutes les 60 s).
docker compose exec hub subnet --config /config/hub.config.toml scan

# Statistiques de l'index global : couverture MBID + doublons inter-membres
# (library/shared/ est montée dans les deux Navidrome).
docker compose exec hub subnet --config /config/hub.config.toml index stats

# Profils des membres (santé, version, extensions OpenSubsonic).
docker compose exec hub subnet --config /config/hub.config.toml members

# Ajouter/retirer un membre à chaud dans le manifeste signé (re-signé en place).
docker compose exec hub subnet --config /config/hub.config.toml members remove navidrome-2
docker compose exec hub subnet --config /config/hub.config.toml members add navidrome-2 \
    --url http://navidrome-2:4534 --service-user subnet \
    --credential-type api_key --credential-env SUBNET_MEMBER_NAVIDROME_2_API_KEY
# → redémarrer le conteneur hub pour prise en compte :
docker compose restart hub
```

### 2. Lecture via la facade OpenSubsonic (depuis l'hôte)

Auth token legacy côté client : `t = md5hex(password + s)` (alice / demo-pass) :

```bash
S=demo; T=$(printf 'demo-pass%s' "$S" | md5sum | cut -d' ' -f1)
AUTH="u=alice&s=$S&t=$T&f=json&v=1.16.1&c=demo"

# ping de la facade
curl -s "http://127.0.0.1:4567/rest/ping.view?$AUTH"

# recherche fédérée sur les 2 membres (search3 servi par l'index global)
curl -s "http://127.0.0.1:4567/rest/search3.view?$AUTH&query=Song" | python3 -m json.tool

# liste des albums du cluster (doublons dédoublonnés par MBID)
curl -s "http://127.0.0.1:4567/rest/getAlbumList2.view?$AUTH&type=alphabeticalByName" | python3 -m json.tool
```

### 3. Lecture d'un morceau (flux relayé via le Hub en v1)

Récupérer un `id` composé (`<membre>.<idLocal>`) dans le résultat de `search3`, puis :

```bash
ID=<id-composé-de-search3>   # ex. navidrome-1.song-xxx
curl -s -o /tmp/track.mp3 -w '%{http_code} %{size_download} octets\n' \
    "http://127.0.0.1:4567/rest/stream.view?$AUTH&id=$ID"
file /tmp/track.mp3          # → Audio file with ID3 … (MP3 relaye par le Hub)
```

### 4. Arrêt

```bash
docker compose down        # conteneurs + réseau (volumes conservés)
docker compose down -v     # idem + volumes (bibliothèques, index, config générée)
```

## Fichiers

| Fichier | Rôle |
|---|---|
| `docker-compose.yml` | 2 Navidrome + `library-gen` + `setup` + `hub` |
| `setup.sh` | provisionnement one-shot (comptes de service, apiKeys, manifeste signé, config) |
| `../Dockerfile` | image du Hub (build release, runtime minimal) |
| `library/`, `config/` | générés au lancement — **gitignorés** (config = secrets de démo locaux) |

La bibliothèque de test est générée par `env/gen_library.py` (10 MP3 de 2 s,
MBID fictifs fixes) : `shared/` montée dans les deux Navidrome → doublons
inter-membres visibles dans `index stats`.

## Limites connues

- Le run `docker compose up` n'a pas été exécuté dans l'environnement de
  rédaction de cette PR (pas de daemon docker) ; la syntaxe du compose a été
  validée (`docker compose config`), ainsi que `bash -n demo/setup.sh`.
- Transport `relay` (v1, issue #58 / SEC-N5) : le flux audio passe par le Hub,
  aucune 302 signée n'est émise.
