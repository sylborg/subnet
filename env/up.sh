#!/usr/bin/env bash
# UNE COMMANDE pour lancer l'environnement de test multi-instances (issue #2) :
#   ./env/up.sh
# Génère la bibliothèque de test si absente, démarre 2x Navidrome + 1x Gonic,
# provisionne les comptes de service et écrit env/hub.config.toml.
set -euo pipefail
cd "$(dirname "$0")"

echo "==> [1/3] bibliothèque de test"
if [[ -z "$(ls -A library 2>/dev/null)" ]]; then
    bash gen_library.sh
else
    echo "  env/library déjà générée, ignoré (rm -rf env/library pour régénérer)"
fi

echo "==> [2/3] démarrage des membres (navidrome-1, navidrome-2, gonic)"
docker compose up -d

echo "==> [3/3] provisionnement (comptes de service, apiKeys, scans, hub.config.toml)"
bash setup_members.sh

cat <<'EOF'

Environnement prêt.
  Membres : navidrome-1 http://127.0.0.1:4533 | navidrome-2 http://127.0.0.1:4534 | gonic http://127.0.0.1:4540
  Hub     : cargo run -- --config env/hub.config.toml   (écoute 127.0.0.1:4567)
  Tests   : set -a; . env/members.env; set +a && cargo test --test client_integration -- --ignored
  Arrêt   : ./env/down.sh
EOF
