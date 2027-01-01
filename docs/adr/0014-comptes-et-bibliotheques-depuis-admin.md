# ADR 0014 — Gérer comptes et bibliothèques depuis `/admin`

- **Statut** : Proposé. Révise l'ADR 0009 (« l'ajout reste en ligne de commande »).
- **Date** : 2026-12-29

## Contexte

Créer un compte ou brancher une bibliothèque impose un terminal, la modification de `config.toml` ou de l'environnement, et un redémarrage. Le mainteneur veut le faire depuis l'interface. Le service ne peut pas écrire dans `/etc/subnet` (`ProtectSystem=strict`), et le manifeste ne contient aucun credential.

## Décision

- `/admin` crée et supprime des comptes, change leur mot de passe et leur bibliothèque de rattachement, ajoute une bibliothèque et change son accès. Effet immédiat, sans redémarrage.
- **Le mot de passe de l'administrateur est redemandé à chacune de ces actions.** Refus en 401 (filtre fail2ban), après une seconde, un essai à la fois.
- **Fichier chiffré** à côté du manifeste (`manifest.comptes` pour `manifest.json`), droits 0600, écriture atomique : comptes créés ici, et mots de passe des accès saisis ici. Le manifeste ne porte toujours qu'un nom de variable ; ce fichier en donne la valeur, avant l'environnement.
- **Chiffrement** (exigé par le mainteneur, 2027-01-01) : ChaCha20-Poly1305, sel et nonce aléatoires à chaque écriture ; un fichier altéré ou ouvert avec une autre clé empêche le démarrage. Crate `ring`, déjà compilée pour TLS.
- **Clé choisie par l'administrateur** (demande du mainteneur) : une phrase d'au moins 20 caractères, dont la clé de chiffrement est dérivée (PBKDF2-HMAC-SHA256, 600 000 tours). Le Hub n'en génère ni n'en propose aucune.
- **Hors du dossier des données** : `accounts_key_file`, prévu pour un credential systemd (`LoadCredentialEncrypted`), lui-même chiffré par la clé de la machine (TPM s'il y en a un) et remis au seul service. Sans clé, la gestion est fermée : aucun repli en clair.
- **Mots de passe de `config.toml`** : `password` et `api_key` acceptent `{ file = "chemin" }`, pour les confier aux mêmes credentials systemd. L'écriture en clair reste admise (démo, développement).
- Un compte de `config.toml` garde son nom, son mot de passe et son rôle dans ce fichier, qui reste un accès de secours. Seul son rattachement se change ici (décision du mainteneur, 2027-01-01) : gardé dans le fichier chiffré, il l'emporte sur celui de `config.toml`, qui n'est pas réécrit.
- **Rien n'est enregistré sans essai** : le compte de service, ou le compte de l'utilisateur sur sa bibliothèque, doit répondre au `ping`. L'adresse passe d'abord les contrôles du manifeste (anti-SSRF, HTTPS). Relais seulement.
- Avant d'écrire, le Hub vérifie qu'il redémarrerait avec le résultat (mêmes règles qu'au chargement).
- Un mot de passe changé ou un compte supprimé ferme ses sessions d'administration.

## Conséquences

- **Surface d'attaque élargie** : qui a le mot de passe d'un administrateur peut désormais, depuis Internet, créer des comptes et brancher un serveur étranger. Une session volée n'y suffit pas ; elle suffit toujours à désactiver ou supprimer une bibliothèque (ADR 0009).
- Changer l'adresse d'une bibliothèque envoie aussi à la nouvelle adresse les accès des utilisateurs qui y sont rattachés.
- Une copie du fichier, une sauvegarde ou un accès en lecture au dossier des données ne livrent aucun mot de passe.
- **Limite** : root, ou qui exécute du code sous l'identité du service, peut encore les obtenir. Le protocole Subsonic (`md5(mot de passe + sel)`) et les accès aux membres imposent au Hub de connaître les mots de passe ; une empreinte ne suffit pas.
- Clé perdue : comptes et accès sont à ressaisir. Elle se sauvegarde à part du fichier.
- Les secrets HMAC de `config.toml` y restent en clair : hors du champ de cet ADR.
- Un compte ajouté à `config.toml` avec un nom déjà créé ici empêche le démarrage (noms uniques), avec le motif.
- Une suppression de bibliothèque ou de compte efface aussi l'accès enregistré ici.

## Alternatives écartées

- **Fichier en clair, droits 0600** (première version de cet ADR) : une sauvegarde ou une copie suffisait à tout lire.
- **Clé dérivée de `manifest_hmac_secret`** : elle serait en clair dans `config.toml`, et changer ce secret rendrait les comptes illisibles.
- **Réécrire `config.toml`** : ouvrirait `/etc/subnet` à l'écriture et perdrait les commentaires.
