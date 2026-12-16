#!/usr/bin/env bash
# Provisionnement de la démo docker compose (issue #24 / F3) — one-shot, exécuté
# par le service `setup` (image du Hub, donc binaire `subnet` disponible).
#
# - attend que les 2 Navidrome répondent à ping (healthcheck compose déjà OK) ;
# - crée le compte de service `subnet` sur chaque membre (API Subsonic standard
#   `createUser`, compte à périmètre réduit : pas de rôle admin) ;
# - crée une apiKey OpenSubsonic (`createApiKey`) ;
# - déclenche un scan complet de chaque bibliothèque (`startScan`) ;
# - écrit /config/hub.config.toml, /config/manifest.json (manifeste signé HMAC
#   via `subnet manifest sign`, issue #5) et /config/members.env.
#
# Note : la création du premier admin Navidrome au premier boot passe par
# POST /auth/createAdmin (endpoint interne Navidrome, accepté uniquement tant
# qu'aucun utilisateur n'existe). C'est de l'outillage de test local, pas une
# dépendance du Hub : les briques du Hub ne parlent que la spec OpenSubsonic.
#
# Tout ce qui est écrit dans /config est local et gitignoré (secrets de démo).
set -euo pipefail

ND1_URL="http://navidrome-1:4533"   # noms de services du réseau compose
ND2_URL="http://navidrome-2:4534"
CONFIG_DIR="${CONFIG_DIR:-/config}"

ADMIN_USER="admin"
ADMIN_PASS="admin-demo"          # démo locale uniquement
SERVICE_USER="subnet"
SERVICE_PASS="subnet-demo"       # compte de service, périmètre réduit
SALT="demosalt1"                 # salt fixe : auth token reproductible

# --- helpers ---------------------------------------------------------------

# MD5 requis par le protocole Subsonic legacy (t = md5hex(password+salt)) :
# outillage de démo local, jamais un stockage de mot de passe.
md5hex() { printf '%s' "$1" | md5sum | awk '{print $1}'; } # NOSONAR (S4790: MD5 imposé par la spec Subsonic)

json_get() { # <json> <clé> — extrait subsonic-response.<clé>
    printf '%s' "$1" | python3 -c \
        "import sys,json;d=json.load(sys.stdin);print(d.get('subsonic-response',{}).get('$2',''))" 2>/dev/null
}

# api <url> <user> <password> <endpoint Subsonic> [param=valeur...]
api() {
    local url=$1 user=$2 pass=$3 endpoint=$4; shift 4
    local t; t=$(md5hex "${pass}${SALT}")
    local args=(
        -G -fsS "$url/rest/$endpoint.view"
        --data-urlencode "u=$user"
        --data-urlencode "s=$SALT"
        --data-urlencode "t=$t"
        --data-urlencode "f=json"
        --data-urlencode "v=1.16.1"
        --data-urlencode "c=subnet-demo"
    )
    local kv
    for kv in "$@"; do args+=(--data-urlencode "$kv"); done
    curl "${args[@]}"
}

wait_ping() { # <url> <nom>
    local url=$1 name=$2 i
    for i in $(seq 1 30); do
        if curl -fsS -o /dev/null "$url/rest/ping.view?f=json" 2>/dev/null; then
            echo "  $name: en ligne ($url)"
            return 0
        fi
        sleep 2
    done
    echo "ERREUR: $name ne répond pas sur $url" >&2
    return 1
}

auth_ok() { # <url> <user> <pass>
    local out status
    out=$(api "$1" "$2" "$3" ping 2>/dev/null) || return 1
    status=$(json_get "$out" status)
    [[ "$status" = "ok" ]]
}

# Crée l'admin Navidrome au premier boot (endpoint interne, voir header).
ensure_navidrome_admin() { # <url>
    local url=$1
    auth_ok "$url" "$ADMIN_USER" "$ADMIN_PASS" && return 0
    curl -fsS -X POST "$url/auth/createAdmin" -H 'Content-Type: application/json' \
        -d "{\"username\":\"$ADMIN_USER\",\"password\":\"$ADMIN_PASS\"}" >/dev/null 2>&1 || \
    curl -fsS -X POST "$url/auth/createAdmin" -H 'Content-Type: application/json' \
        -d "{\"userName\":\"$ADMIN_USER\",\"password\":\"$ADMIN_PASS\"}" >/dev/null 2>&1 || true
    auth_ok "$url" "$ADMIN_USER" "$ADMIN_PASS"
}

# Crée le compte de service via l'endpoint Subsonic standard createUser.
create_service_user() { # <url>
    local url=$1 out status
    out=$(api "$url" "$ADMIN_USER" "$ADMIN_PASS" createUser \
        "username=$SERVICE_USER" \
        "password=$SERVICE_PASS" \
        "email=subnet@localhost" \
        "ldapAuthenticated=false" \
        "adminRole=false" \
        "settingsRole=true" \
        "downloadRole=true" \
        "uploadRole=false" \
        "playlistRole=false" \
        "coverArtRole=true" \
        "commentRole=false" \
        "podcastRole=false" \
        "streamRole=true" \
        "jukeboxRole=false" \
        "shareRole=false" 2>/dev/null) || out='{"subsonic-response":{"status":"failed"}}'
    status=$(json_get "$out" status)
    if [[ "$status" = "ok" ]]; then
        echo "  $url: compte de service '$SERVICE_USER' créé"
    elif auth_ok "$url" "$SERVICE_USER" "$SERVICE_PASS"; then
        echo "  $url: compte de service '$SERVICE_USER' déjà présent"
    else
        echo "  ERREUR createUser sur $url: $out" >&2
        return 1
    fi
}

create_api_key() { # <url> -> affiche la clé
    api "$1" "$SERVICE_USER" "$SERVICE_PASS" createApiKey | json_get - apiKey
}

rand_hex() { od -An -N32 -tx1 /dev/urandom | tr -d ' \n'; }

# --- provisioning ----------------------------------------------------------

mkdir -p "$CONFIG_DIR"

echo "==> attente des membres"
wait_ping "$ND1_URL" "navidrome-1"
wait_ping "$ND2_URL" "navidrome-2"

echo "==> comptes de service"
ensure_navidrome_admin "$ND1_URL" || { echo "ERREUR: admin navidrome-1" >&2; exit 1; }
ensure_navidrome_admin "$ND2_URL" || { echo "ERREUR: admin navidrome-2" >&2; exit 1; }
create_service_user "$ND1_URL"
create_service_user "$ND2_URL"

ND1_KEY=$(create_api_key "$ND1_URL")
ND2_KEY=$(create_api_key "$ND2_URL")
[ -n "$ND1_KEY" ] && [ -n "$ND2_KEY" ] || { echo "ERREUR: apiKey non créée" >&2; exit 1; }

echo "==> scan des bibliothèques"
api "$ND1_URL" "$ADMIN_USER" "$ADMIN_PASS" startScan "fullScan=true" >/dev/null 2>&1 || true
api "$ND2_URL" "$ADMIN_USER" "$ADMIN_PASS" startScan "fullScan=true" >/dev/null 2>&1 || true

echo "==> écriture de hub.config.toml, manifest signé et members.env"
HUB_HMAC_SECRET=$(rand_hex)

cat > "$CONFIG_DIR/hub.config.toml" <<EOF
# Config Hub générée pour la démo docker (issue #24). Locale, gitignorée.
listen_addr = "0.0.0.0:4567"
database_url = "sqlite:////data/subnet.db?mode=rwc"
manifest_path = "/config/manifest.json"
manifest_hmac_secret = "hex:${HUB_HMAC_SECRET}"
stream_token_secret = "hex:$(rand_hex)"
stream_token_ttl_secs = 300
scan_interval_secs = 60
health_check_interval_secs = 10

[[users]]
name = "alice"
password = "demo-pass"
EOF

# Corps du manifeste (non signé) : transport "relay" (v1, issue #58 / SEC-N5) ;
# credentials jamais en clair, références env: uniquement (issue #5).
cat > "$CONFIG_DIR/manifest.unsigned.json" <<EOF
{
  "version": 1,
  "cluster": "demo",
  "allow_nested": false,
  "members": [
    {
      "id": "navidrome-1",
      "url": "$ND1_URL",
      "transport": "relay",
      "service_user": "$SERVICE_USER",
      "contact": "demo@localhost",
      "credential": { "type": "api_key", "env": "SUBNET_MEMBER_NAVIDROME_1_API_KEY" }
    },
    {
      "id": "navidrome-2",
      "url": "$ND2_URL",
      "transport": "relay",
      "service_user": "$SERVICE_USER",
      "contact": "demo@localhost",
      "credential": { "type": "api_key", "env": "SUBNET_MEMBER_NAVIDROME_2_API_KEY" }
    }
  ]
}
EOF

# Signature HMAC du manifeste via le binaire du Hub (issue #5).
subnet --config "$CONFIG_DIR/hub.config.toml" manifest sign \
    --input "$CONFIG_DIR/manifest.unsigned.json" \
    --output "$CONFIG_DIR/manifest.json"

cat > "$CONFIG_DIR/members.env" <<EOF
# Credentials des comptes de service, lus par le Hub au chargement du manifeste
# signé (issue #5) — jamais en clair dans le dépôt. Démo locale, gitignoré.
SUBNET_MEMBER_NAVIDROME_1_API_KEY=$ND1_KEY
SUBNET_MEMBER_NAVIDROME_2_API_KEY=$ND2_KEY
EOF
chmod 600 "$CONFIG_DIR/members.env"

echo "==> OK. Démo provisionnée : facade sur http://127.0.0.1:4567 (alice / demo-pass)"
