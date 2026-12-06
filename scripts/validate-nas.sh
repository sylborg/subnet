#!/usr/bin/env bash
# Validation du Hub contre le NAS réel — test d'acceptation de l'issue #29 (A5), hors CI.
#
# Usage :
#   ./scripts/validate-nas.sh [URL_DU_HUB]     # défaut : http://localhost:4533
#
# Exemple (depuis la machine du Hub, ou tout poste du LAN) :
#   ./scripts/validate-nas.sh http://192.168.1.50:4533
#
# Aucun secret requis : en v1 la facade n'authentifie pas encore les clients
# (paramètres u/s/t factices) → Hub à réserver au LAN de confiance.
# Ne jamais passer l'URL réelle du NAS ni de mot de passe dans ce script.
#
# Dépendances : curl, python3, stat. Le Hub doit tourner (./subnet --config config.toml).
set -euo pipefail

HUB="${1:-http://localhost:4533}"
Q="f=json&v=1.16.1&c=validate&u=alice&s=x&t=y"
pass=0
fail=0

check() { # check <libellé> <0=ok>
  if [[ "$2" -eq 0 ]]; then
    echo "PASS  $1"
    pass=$((pass + 1))
  else
    echo "FAIL  $1"
    fail=$((fail + 1))
  fi
}

echo "== Validation du Hub $HUB (issue #29) =="

# 1. ping : la facade répond comme un Subsonic ordinaire.
PING=$(curl -sf "$HUB/rest/ping.view?$Q" || true)
if echo "$PING" | grep -q '"status":"ok"'; then rc=0; else rc=1; fi
check "ping facade → status ok" $rc

# 2. getOpenSubsonicExtensions vide (membre Subsonic pur → mode noyau 1.13+).
EXT=$(curl -sf "$HUB/rest/getOpenSubsonicExtensions.view?$Q" || true)
if echo "$EXT" | grep -q '"openSubsonicExtensions":\[\]'; then rc=0; else rc=1; fi
check "getOpenSubsonicExtensions → [] (aucune extension annoncée)" $rc

# 3. search3 : résultats du NAS avec IDs composés nas.<idLocal> (sans MBID requis).
SR=$(curl -sf "$HUB/rest/search3.view?$Q&query=love&songCount=10" || true)
SONG=$(echo "$SR" | python3 -c "
import sys, json
try:
    d = json.load(sys.stdin)['subsonic-response']['searchResult3']['song']
    print(d[0]['id'] if d else '')
except Exception:
    print('')" 2>/dev/null || true)
if [[ -z "$SONG" ]]; then
  # repli : query vide = tout le catalogue (accepté par la spec)
  SR=$(curl -sf "$HUB/rest/search3.view?$Q&query=&songCount=10" || true)
  SONG=$(echo "$SR" | python3 -c "
import sys, json
try:
    d = json.load(sys.stdin)['subsonic-response']['searchResult3']['song']
    print(d[0]['id'] if d else '')
except Exception:
    print('')" 2>/dev/null || true)
fi
if echo "$SR" | grep -q '"id":"nas\.'; then rc=0; else rc=1; fi
check "search3 → IDs composés nas.<idLocal>" $rc
if [[ -n "$SONG" ]] && [[ "$SONG" == nas.* ]]; then rc=0; else rc=1; fi
check "search3 → morceau trouvé : $SONG" $rc

# 4. getAlbumList2 : albums du NAS, IDs composés.
AL=$(curl -sf "$HUB/rest/getAlbumList2.view?$Q&type=alphabeticalByName&size=3&offset=0" || true)
NALBUMS=$(echo "$AL" | python3 -c "
import sys, json
try:
    print(len(json.load(sys.stdin)['subsonic-response']['albumList2']['album']))
except Exception:
    print(0)" 2>/dev/null || echo 0)
if [[ "$NALBUMS" -gt 0 ]] && echo "$AL" | grep -q '"id":"nas\.'; then rc=0; else rc=1; fi
check "getAlbumList2 → $NALBUMS album(s), IDs composés" $rc

if [[ -n "$SONG" ]] && [[ "$SONG" == nas.* ]]; then
  # 5. stream complet : 200 audio (transport=relay, flux Hub→NAS) ou 307 puis
  #    200 en suivant la 302 signée (transport=direct). On suit la redirect (-L).
  OUT=$(mktemp)
  FIRST=$(curl -s -o /dev/null -w "%{http_code}" "$HUB/rest/stream?id=$SONG&$Q" || echo 000)
  CODE=$(curl -sL -o "$OUT" -w "%{http_code}" "$HUB/rest/stream?id=$SONG&$Q" || echo 000)
  CT=$(curl -sL -o /dev/null -w "%{content_type}" "$HUB/rest/stream?id=$SONG&$Q" || echo "")
  SIZE=$(stat -c%s "$OUT" 2>/dev/null || echo 0)
  rm -f "$OUT"
  if [[ "$CODE" = "200" ]] && [[ "$CT" == audio/* ]] && [[ "$SIZE" -gt 0 ]]; then rc=0; else rc=1; fi
  check "stream $SONG → $FIRST puis $CODE $CT ${SIZE} octets" $rc

  # 6. stream avec Range → 206 Partial Content (redirects suivies).
  RCODE=$(curl -sL -o /dev/null -w "%{http_code}" -H "Range: bytes=0-1023" "$HUB/rest/stream?id=$SONG&$Q" || echo 000)
  if [[ "$RCODE" = "206" ]]; then rc=0; else rc=1; fi
  check "stream Range bytes=0-1023 → 206" $rc

  # 7. getCoverArt (id composé) → 200 image.
  COVER=$(echo "$SR" | python3 -c "
import sys, json
try:
    s = json.load(sys.stdin)['subsonic-response']['searchResult3']['song'][0]
    print(s.get('coverArt') or '')
except Exception:
    print('')" 2>/dev/null || true)
  if [[ -n "$COVER" ]] && [[ "$COVER" == nas.* ]]; then
    CCODE=$(curl -s -o /dev/null -w "%{http_code}" "$HUB/rest/getCoverArt?id=$COVER&$Q" || echo 000)
    CCT=$(curl -s -o /dev/null -w "%{content_type}" "$HUB/rest/getCoverArt?id=$COVER&$Q" || echo "")
    if [[ "$CCODE" = "200" ]] && [[ "$CCT" == image/* ]]; then rc=0; else rc=1; fi
    check "getCoverArt $COVER → 200 $CCT" $rc
  else
    check "getCoverArt (pas de coverArt sur ce morceau)" 1
  fi
fi

echo
echo "Résultat : $pass PASS, $fail FAIL — Hub: $HUB"
[[ "$fail" -eq 0 ]]
