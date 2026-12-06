#!/usr/bin/env bash
# Génère la bibliothèque de test (env/library/) : 10 MP3 taggés couvrant
# doublons inter-membres, MBID absents et métadonnées incohérentes.
#
# Préfère le conteneur "library-gen" (docker compose, profil tools) pour ne
# rien installer sur l'hôte ; repli sur ffmpeg + python3 locaux.
set -euo pipefail
cd "$(dirname "$0")"

if command -v docker >/dev/null 2>&1 && docker info >/dev/null 2>&1; then
    echo "==> génération via le conteneur library-gen"
    docker compose --profile tools run --rm --build library-gen gen_library.py --out library
elif command -v ffmpeg >/dev/null 2>&1 && command -v python3 >/dev/null 2>&1; then
    echo "==> génération en local (ffmpeg + python3)"
    python3 gen_library.py --out library
else
    echo "ERREUR: il faut 'docker compose' OU 'ffmpeg' + 'python3' localement." >&2
    exit 1
fi
