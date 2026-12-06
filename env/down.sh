#!/usr/bin/env bash
# Arrête l'environnement de test multi-instances.
#   ./env/down.sh        → arrête les conteneurs (données conservées)
#   ./env/down.sh -v     → arrête ET supprime les volumes (reset complet)
set -euo pipefail
cd "$(dirname "$0")"
if [[ "${1:-}" = "-v" ]]; then
    docker compose down -v
else
    docker compose down
fi
echo "Environnement arrêté."
