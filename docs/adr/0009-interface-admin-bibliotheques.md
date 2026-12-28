# ADR 0009 — Interface d'administration des bibliothèques

- **Statut** : Accepté par le mainteneur le 2026-12-22.
- **Date** : 2026-12-22
- **Révision proposée** : l'ADR 0014 ajoute les bibliothèques et les comptes à cette interface.
- **Rôle** : Architecte (`docs/ai/agents/architecte.md`). Sortie Markdown uniquement.

## Contexte

Retirer une bibliothèque impose aujourd'hui un terminal (`subnet members remove`, `src/main.rs`), et la désactiver temporairement n'est pas possible. Le mainteneur veut une interface web propre à Subnet pour **activer, désactiver et supprimer** les bibliothèques existantes. L'ajout reste en ligne de commande.

Arbitrages du mainteneur (2026-12-22) : désactiver **garde** l'index ; supprimer est une **suppression réelle** ; l'interface est **accessible depuis Internet**.

Faits qui contraignent la solution :
- le service tourne avec `ProtectSystem=strict` : il ne peut pas réécrire `/etc/subnet/manifest.json` ;
- un membre `down` reste **visible** en navigation, l'index étant un cache lisible (`src/query/engine.rs`, `Sources::display`) : désactiver ne peut pas se réduire à un statut ;
- un `home_member` absent du manifeste fait **refuser le démarrage** (`src/identity/mod.rs`), et `members remove` ne le vérifie pas.

## Décision

### Interface
Pages HTML rendues par le Hub sous `/admin`, formulaires simples : pas de JavaScript, de framework ni de dépendance de gabarits. Une liste (id, URL, santé, nombre d'entrées, état) et les actions. La suppression demande de retaper l'id.

### Authentification (NOUVEAU, à valider)
- `admin = true` sur un `[[users]]` de la configuration ; faux par défaut. Sans administrateur, `/admin` répond 404.
- HTTP Basic, sur HTTPS seulement (assuré par nginx). Mot de passe exigé (pas d'apiKey), comparé en temps constant, jamais journalisé.
- Les actions sont des `POST`, refusés si `Origin` ne correspond pas à l'hôte : le navigateur renvoyant seul les identifiants Basic, c'est la protection CSRF.
- Force brute : le filtre fail2ban existant bannit déjà les 401 répétés du vhost.
- Un administrateur n'obtient **aucun** droit de plus sur l'API Subsonic (`adminRole` reste faux).

### Désactiver / réactiver
État persisté dans une table `member_state` (entité SeaORM), appliqué à chaud. Un membre désactivé n'est plus sondé, scanné ni relayé, et ses entrées sont **exclues de toute lecture** de l'index, à un seul endroit (le store). Ses entrées et favoris sont conservés : la réactivation est immédiate.

Nuance sur l'invariant §5 : l'entrée pointe toujours vers un membre connu du registre, mais temporairement masqué.

### Supprimer (NOUVEAU, à valider)
Même logique que `subnet members remove` (factorisée) : membre retiré, manifeste re-signé, index purgé, à chaud.
Le manifeste passe dans `/var/lib/subnet/manifest.json` (`manifest_path`), écriture atomique, copie `.bak` de la version précédente.

### Garde-fous (interface **et** CLI)
Refus, avec le motif, de désactiver ou supprimer :
- la bibliothèque de rattachement d'un utilisateur ;
- la dernière bibliothèque active.

## Conséquences

- **Surface d'attaque** : le mot de passe d'un administrateur permet, depuis Internet, de masquer ou retirer des bibliothèques. Il ne permet ni d'ajouter un membre ni de changer une URL : le périmètre ne peut pas être élargi (invariant §2).
- **Manifeste** : le processus peut désormais écrire le fichier. Il détenait déjà le secret de signature.
- **Migration manuelle** : déplacer le manifeste, ajuster `manifest_path`, désigner l'administrateur, redémarrer.
- **Retour arrière** : une suppression se répare par `members add`, puis un scan complet.
- **Lectures** : le filtre des désactivés touche toutes les requêtes d'index ; test dédié par famille (navigation, recherche, listes, favoris, flux).
- **Audit** : revue par l'agent auditeur-sécurité avant mise en production.

## Alternatives écartées

- **Suppression par masquage en base** : manifeste inchangé et réversible, mais « supprimer » ne supprimerait pas (écarté par le mainteneur).
- **Accès réseau local seul** : surface nulle depuis Internet (écarté par le mainteneur).
- **Purger à la désactivation** : impose un scan complet à la réactivation (écarté par le mainteneur).
- **Page de connexion avec session** : plus confortable (déconnexion), mais ajoute cookies, expiration et jetons CSRF sans besoin présent.
- **Application séparée** : second service à déployer sur un NAS déjà saturé.

## Révision du 2026-12-23 — mire de connexion

Demande du mainteneur : une vraie page de connexion, au style de la Médiathèque. Elle remplace HTTP Basic, et lève l'alternative écartée « Page de connexion avec session ».

- Formulaire `POST /admin/connexion` ; refus en 401, pour le filtre fail2ban.
- Jeton aléatoire de 256 bits en cookie `HttpOnly; Secure; SameSite=Strict; Path=/admin`, valable 8 h, gardé en mémoire : un redémarrage déconnecte.
- Déconnexion par `POST /admin/deconnexion`.
- La vérification d'`Origin` reste en place sur tous les formulaires.
