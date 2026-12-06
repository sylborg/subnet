# Image de génération de la bibliothèque de test (profil "tools" du compose) :
# python3 (stdlib) + ffmpeg. Aucun paquet pip : le tagueur ID3v2.4 est écrit
# en pur Python dans gen_library.py.
FROM python:3.12-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ffmpeg \
    && rm -rf /var/lib/apt/lists/*

# Ne pas tourner en root (S6471) : user dédié, UID 1000 (courant en local).
RUN useradd -m -u 1000 tooluser
USER tooluser
WORKDIR /work
ENTRYPOINT ["python3"]
