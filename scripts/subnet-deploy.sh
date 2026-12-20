#!/usr/bin/env bash
# Côté serveur, installé en root : /usr/local/sbin/subnet-deploy (voir
# docs/deploiement-ci.md). Lit un binaire Subnet sur stdin, sauvegarde la base,
# remplace /opt/subnet/subnet, redémarre le service ; si le service ne
# démarre pas, restaure l'ancien binaire ET la base (une migration a pu passer).
set -euo pipefail
[ "$(id -u)" = 0 ] || { echo "Lancer avec sudo" >&2; exit 1; }

BIN=/opt/subnet/subnet
DB=/var/lib/subnet
BACKUP=/var/backups/subnet
tmp=$(mktemp /opt/subnet/subnet.new.XXXXXX)
trap 'rm -f "$tmp"' EXIT

cat > "$tmp"
[ "$(head -c4 "$tmp")" = $'\x7fELF' ] || { echo "Entrée stdin : pas un binaire ELF" >&2; exit 1; }
chmod 755 "$tmp"

systemctl stop subnet
rm -rf "$BACKUP" && mkdir -p "$BACKUP"
cp -p "$DB"/subnet.db* "$BACKUP"/
cp -p "$BIN" "$BIN.prev"
mv "$tmp" "$BIN"
systemctl start subnet
sleep 8

if systemctl is-active --quiet subnet; then
  echo "Déploiement OK"
  exit 0
fi
echo "Échec du démarrage : retour arrière" >&2
journalctl -u subnet --no-pager -n 20 >&2 || true
systemctl stop subnet || true
cp -p "$BIN.prev" "$BIN"
rm -f "$DB"/subnet.db*
cp -p "$BACKUP"/subnet.db* "$DB"/
chown subnet:subnet "$DB"/subnet.db*
systemctl start subnet
exit 1
