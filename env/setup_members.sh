#!/usr/bin/env bash
# Provisionnement de l'environnement de test multi-instances (issue #2 / A2).
#
# - attend que les 3 membres répondent à ping ;
# - crée le compte de service `subnet` sur chaque membre (API Subsonic
#   standard `createUser`, compte à périmètre réduit : pas de rôle admin) ;
# - crée une apiKey OpenSubsonic (`createApiKey`) quand le membre déclare
#   l'extension apiKeyAuthentication (Navidrome oui, Gonic non) ;
# - déclenche un scan complet de chaque bibliothèque (`startScan`) ;
# - écrit env/hub.config.toml (config prête pour le Hub), env/manifest.json
#   (manifeste de cluster signé HMAC, issue #5) et env/members.env
#   (variables SUBNET_TEST_* pour tests/client_integration.rs + SUBNET_MEMBER_*
#   pour les credentials des comptes de service, lus au chargement).
#
# Note : la création du premier admin Navidrome au premier boot passe par
# POST /auth/createAdmin (endpoint interne Navidrome, accepté uniquement tant
# qu'aucun utilisateur n'existe). C'est de l'outillage de test local, pas une
# dépendance du Hub : les briques du Hub ne parlent que la spec OpenSubsonic.
set -euo pipefail
cd "$(dirname "$0")"

ND1_URL="${ND1_URL:-http://127.0.0.1:4533}"
ND2_URL="${ND2_URL:-http://127.0.0.1:4534}"
GONIC_URL="${GONIC_URL:-http://127.0.0.1:4540}"

ADMIN_USER="admin"
ADMIN_PASS="admin-env-test"        # env de test local uniquement
SERVICE_USER="subnet"
SERVICE_PASS="subnet-env-test"     # compte de service, périmètre réduit
SALT="envsalt01"                   # salt fixe : auth token reproductible

# --- helpers ---------------------------------------------------------------

# MD5 requis par le protocole Subsonic legacy (t = md5hex(password+salt)) :
# outillage de test local, jamais un stockage de mot de passe.
md5hex() { printf '%s' "$1" | md5sum | awk '{print $1}'; } # NOSONAR (S4790: MD5 imposé par la spec Subsonic)

json_get() { # <json> <clé> — extrait subsonic-response.<clé>
    local json=$1 key=$2
    if command -v python3 >/dev/null 2>&1; then
        printf '%s' "$json" | python3 -c \
            "import sys,json;d=json.load(sys.stdin);print(d.get('subsonic-response',{}).get('$key',''))" 2>/dev/null && return 0
    fi
    printf '%s' "$json" | grep -o "\"$key\"[[:space:]]*:[[:space:]]*\"[^\"]*\"" | head -1 | sed 's/.*:"//;s/"$//'
}

# api <url> <user> <password> <endpoint Subsonic> [param=valeur...]
# Auth token legacy (u/s/t=md5(password+salt)) — supportée par tous les membres.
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
        --data-urlencode "c=subnet-env"
    )
    local kv
    for kv in "$@"; do args+=(--data-urlencode "$kv"); done
    curl "${args[@]}"
}

wait_ping() { # <url> <nom>
    local url=$1 name=$2 i
    for i in $(seq 1 60); do
        if curl -fsS -o /dev/null "$url/rest/ping.view?f=json" 2>/dev/null; then
            echo "  $name: en ligne ($url)"
            return 0
        fi
        sleep 2
    done
    echo "ERREUR: $name ne répond pas sur $url" >&2
    return 1
}

# true si l'auth token user/pass fonctionne contre <url>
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
create_service_user() { # <url> <admin_user> <admin_pass>
    local url=$1 au=$2 ap=$3 out status
    out=$(api "$url" "$au" "$ap" createUser \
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
        "shareRole=false" 2>/dev/null) || out='{"subsonic-response":{"status":"failed","error":{"code":0,"message":"createUser a échoué"}}}'
    status=$(json_get "$out" status)
    if [[ "$status" = "ok" ]]; then
        echo "  compte de service '$SERVICE_USER' créé"
    elif auth_ok "$url" "$SERVICE_USER" "$SERVICE_PASS"; then
        echo "  compte de service '$SERVICE_USER' déjà présent"
    else
        echo "  ERREUR createUser: $out" >&2
        return 1
    fi
}

# apiKey OpenSubsonic du compte de service (extension apiKeyAuthentication).
create_api_key() { # <url> -> affiche la clé
    api "$1" "$SERVICE_USER" "$SERVICE_PASS" createApiKey | json_get - apiKey
}

# --- provisioning ----------------------------------------------------------

echo "==> attente des membres"
wait_ping "$ND1_URL" "navidrome-1"
wait_ping "$ND2_URL" "navidrome-2"
wait_ping "$GONIC_URL" "gonic"

echo "==> comptes"
ensure_navidrome_admin "$ND1_URL" || { echo "ERREUR: admin navidrome-1" >&2; exit 1; }
ensure_navidrome_admin "$ND2_URL" || { echo "ERREUR: admin navidrome-2" >&2; exit 1; }
auth_ok "$GONIC_URL" admin admin || echo "  note: gonic — login admin/admin par défaut indisponible" >&2

create_service_user "$ND1_URL" "$ADMIN_USER" "$ADMIN_PASS"
create_service_user "$ND2_URL" "$ADMIN_USER" "$ADMIN_PASS"
create_service_user "$GONIC_URL" admin admin

ND1_KEY=""; ND2_KEY=""
if api "$ND1_URL" "$SERVICE_USER" "$SERVICE_PASS" getOpenSubsonicExtensions 2>/dev/null | grep -q apiKeyAuthentication; then
    ND1_KEY=$(create_api_key "$ND1_URL")
    echo "  navidrome-1: apiKey créée"
fi
if api "$ND2_URL" "$SERVICE_USER" "$SERVICE_PASS" getOpenSubsonicExtensions 2>/dev/null | grep -q apiKeyAuthentication; then
    ND2_KEY=$(create_api_key "$ND2_URL")
    echo "  navidrome-2: apiKey créée"
fi
if api "$GONIC_URL" "$SERVICE_USER" "$SERVICE_PASS" getOpenSubsonicExtensions 2>/dev/null | grep -q apiKeyAuthentication; then
    echo "  gonic: apiKeyAuthentication déclarée"
else
    echo "  gonic: apiKeyAuthentication NON déclarée → auth token (u/s/t) pour ce membre"
fi

echo "==> scan des bibliothèques"
api "$ND1_URL" "$ADMIN_USER" "$ADMIN_PASS" startScan "fullScan=true" >/dev/null 2>&1 || true
api "$ND2_URL" "$ADMIN_USER" "$ADMIN_PASS" startScan "fullScan=true" >/dev/null 2>&1 || true
api "$GONIC_URL" admin admin startScan >/dev/null 2>&1 || true

echo "==> écriture de hub.config.toml, manifest signé et members.env"
rand_hex() { openssl rand -hex 32 2>/dev/null || python3 -c "import secrets;print(secrets.token_hex(32))"; }
HUB_HMAC_SECRET=$(rand_hex)

# --- Config TOML du Hub (secrets du Hub uniquement ; les membres sont dans le
# manifeste signé, issue #5). NE PAS COMMITTER (gitignorée).
cat > hub.config.toml <<EOF
# Config Hub générée pour l'environnement de test local (issue #2 / A2).
# NE PAS COMMITTER (gitignorée).
# Lancer le Hub depuis la racine du dépôt :
#   cargo run -- --config env/hub.config.toml

listen_addr = "127.0.0.1:4567"
database_url = "sqlite://subnet-env.db?mode=rwc"
manifest_path = "env/manifest.json"
manifest_hmac_secret = "hex:${HUB_HMAC_SECRET}"
stream_token_secret = "hex:$(rand_hex)"
stream_token_ttl_secs = 300
scan_interval_secs = 60

[[users]]
name = "alice"
password = "alice-env-test"
EOF

# --- Manifeste de cluster (corps non signé) : les credentials ne sont JAMAIS
# en clair, le manifeste ne porte que des références env: (issue #5).
# Gonic ne déclare pas apiKeyAuthentication -> credential "password".
python3 - "$ND1_URL" "$ND2_URL" "$GONIC_URL" "$SERVICE_USER" <<'PY'
import json, sys
nd1, nd2, gonic, user = sys.argv[1:5]
members = [
    {"id": "navidrome-1", "url": nd1, "transport": "direct", "service_user": user,
     "contact": "env-test", "credential": {"type": "api_key", "env": "SUBNET_MEMBER_NAVIDROME_1_API_KEY"}},
    {"id": "navidrome-2", "url": nd2, "transport": "direct", "service_user": user,
     "contact": "env-test", "credential": {"type": "api_key", "env": "SUBNET_MEMBER_NAVIDROME_2_API_KEY"}},
    {"id": "gonic", "url": gonic, "transport": "direct", "service_user": user,
     "contact": "env-test", "credential": {"type": "password", "env": "SUBNET_MEMBER_GONIC_PASSWORD"}},
]
body = {"version": 1, "cluster": "env-test", "allow_nested": False, "members": members}
with open("manifest.unsigned.json", "w") as f:
    json.dump(body, f, indent=2, ensure_ascii=False)
    f.write("\n")
PY

# --- Signature HMAC du manifeste via le binaire du Hub (depuis la racine).
(cd .. && cargo run -q --bin subnet -- --config env/hub.config.toml \
    manifest sign --input env/manifest.unsigned.json --output env/manifest.json)

# --- Variables d'environnement : credentials des comptes de service (membres)
# + variables SUBNET_TEST_* pour tests/client_integration.rs (issue #2).
cat > members.env <<EOF
# Variables pour tests/client_integration.rs (env de test local, issue #2).
# Usage : set -a; . env/members.env; set +a
#         cargo test --test client_integration -- --ignored
export SUBNET_TEST_NAVIDROME_URL="$ND1_URL"
export SUBNET_TEST_NAVIDROME_USER="$SERVICE_USER"
export SUBNET_TEST_NAVIDROME_PASSWORD="$SERVICE_PASS"
export SUBNET_TEST_NAVIDROME_APIKEY="$ND1_KEY"
export SUBNET_TEST_GONIC_URL="$GONIC_URL"
export SUBNET_TEST_GONIC_USER="$SERVICE_USER"
export SUBNET_TEST_GONIC_PASSWORD="$SERVICE_PASS"

# Credentials des comptes de service lus par le Hub au chargement du manifeste
# signé (issue #5) — jamais en clair dans le dépôt.
export SUBNET_MEMBER_NAVIDROME_1_API_KEY="$ND1_KEY"
export SUBNET_MEMBER_NAVIDROME_2_API_KEY="$ND2_KEY"
export SUBNET_MEMBER_GONIC_PASSWORD="$SERVICE_PASS"
EOF

echo "==> OK. Membres provisionnés :"
echo "    navidrome-1 : $ND1_URL   navidrome-2 : $ND2_URL   gonic : $GONIC_URL"
echo "    compte de service : $SERVICE_USER / $SERVICE_PASS (jamais les credentials finaux)"
echo "    config Hub : env/hub.config.toml   manifeste signé : env/manifest.json"
echo "    variables : env/members.env (set -a; . env/members.env; set +a)"
