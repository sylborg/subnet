# ADR 0014 — Gérer comptes et bibliothèques depuis `/admin`

- **Statut** : Proposé. Révise l'ADR 0009 (« l'ajout reste en ligne de commande »).
- **Date** : 2026-12-29

## Contexte

Créer un compte ou brancher une bibliothèque impose un terminal, la modification de `config.toml` ou de l'environnement, et un redémarrage. Le mainteneur veut le faire depuis l'interface. Le service ne peut pas écrire dans `/etc/subnet` (`ProtectSystem=strict`), et le manifeste ne contient aucun credential.

## Décision

- `/admin` crée et supprime des comptes, change leur mot de passe et leur bibliothèque de rattachement, ajoute une bibliothèque et change son accès. Effet immédiat, sans redémarrage.
- **Le mot de passe de l'administrateur est redemandé à chacune de ces actions.** Refus en 401 (filtre fail2ban), après une seconde, un essai à la fois.
- **Fichier privé** à côté du manifeste (`manifest.comptes.json` pour `manifest.json`), droits 0600, écriture atomique : comptes créés ici, et mots de passe des accès saisis ici. Le manifeste ne porte toujours qu'un nom de variable ; ce fichier en donne la valeur, avant l'environnement.
- Un compte de `config.toml` garde son nom, son mot de passe et son rôle dans ce fichier, qui reste un accès de secours. Seul son rattachement se change ici (décision du mainteneur, 2027-01-01) : gardé dans le fichier privé, il l'emporte sur celui de `config.toml`, qui n'est pas réécrit.
- **Rien n'est enregistré sans essai** : le compte de service, ou le compte de l'utilisateur sur sa bibliothèque, doit répondre au `ping`. L'adresse passe d'abord les contrôles du manifeste (anti-SSRF, HTTPS). Relais seulement.
- Avant d'écrire, le Hub vérifie qu'il redémarrerait avec le résultat (mêmes règles qu'au chargement).
- Un mot de passe changé ou un compte supprimé ferme ses sessions d'administration.

## Conséquences

- **Surface d'attaque élargie** : qui a le mot de passe d'un administrateur peut désormais, depuis Internet, créer des comptes et brancher un serveur étranger. Une session volée n'y suffit pas ; elle suffit toujours à désactiver ou supprimer une bibliothèque (ADR 0009).
- Changer l'adresse d'une bibliothèque envoie aussi à la nouvelle adresse les accès des utilisateurs qui y sont rattachés.
- **Mots de passe lisibles sur le disque**, comme dans `config.toml` : le protocole Subsonic (`md5(mot de passe + sel)`) interdit de n'en garder qu'une empreinte. Le fichier est à inclure dans les sauvegardes, et à protéger comme elles.
- Un compte ajouté à `config.toml` avec un nom déjà créé ici empêche le démarrage (noms uniques), avec le motif.
- Une suppression de bibliothèque ou de compte efface aussi l'accès enregistré ici.

## Alternatives écartées

- **Chiffrer le fichier avec le secret du Hub** : la clé serait lisible par le même utilisateur système ; protection apparente.
- **Réécrire `config.toml`** : ouvrirait `/etc/subnet` à l'écriture et perdrait les commentaires.
