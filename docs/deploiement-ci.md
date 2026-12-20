# Déploiement automatique (CI → serveur)

À chaque push sur `main`, une fois tous les jobs de qualité verts, le job
`deploy` de `.github/workflows/ci.yml` compile le binaire release et l'envoie
en SSH au serveur, qui le remplace via `scripts/subnet-deploy.sh`.

Sécurité : une clé SSH dédiée, **restreinte** par `authorized_keys` à une seule
commande (`sudo subnet-deploy`) ; `sudo` n'autorise que ce script, détenu par
root. Une clé CI volée ne donne pas de shell.

## Mise en place unique

1. Sur le serveur, installer le script (root) :
   `sudo install -m 755 -o root -g root scripts/subnet-deploy.sh /usr/local/sbin/subnet-deploy`
2. Autoriser uniquement cette commande (`sudo visudo -f /etc/sudoers.d/subnet-deploy`) :
   `takeshi ALL=(root) NOPASSWD: /usr/local/sbin/subnet-deploy`
3. Générer la clé (poste local, sans passphrase) :
   `ssh-keygen -t ed25519 -N '' -C subnet-ci -f ./subnet-ci`
   puis dans `~takeshi/.ssh/authorized_keys` :
   `restrict,command="sudo /usr/local/sbin/subnet-deploy" ssh-ed25519 AAAA… subnet-ci`
4. GitHub → Settings → Environments → `production` (y ajouter au besoin une
   relecture obligatoire), avec les secrets :
   - `DEPLOY_SSH_KEY` : contenu de la clé privée `subnet-ci` ;
   - `DEPLOY_KNOWN_HOSTS` : sortie de `ssh-keyscan -t ed25519 spa.szklarek.fr`
     (vérifier l'empreinte) ;
   - variable `DEPLOY_TARGET` : `takeshi@spa.szklarek.fr`.
5. Supprimer la clé privée locale.

## Comportement

- Base sauvegardée dans `/var/backups/subnet/` (une seule génération) avant
  chaque déploiement, ancien binaire dans `/opt/subnet/subnet.prev`.
- Si le service n'est pas actif 8 s après redémarrage : retour arrière du
  binaire et de la base, le job échoue.
- Un déploiement à la fois (`concurrency`), jamais annulé en cours.
- Déploiement manuel de secours : `workflow_dispatch` impossible volontairement
  (seul `main` vert déploie) ; sinon `maj.sh` reste utilisable à la main.
