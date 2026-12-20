# ADR 0008 — Rapatrier un album d'un membre vers sa propre bibliothèque

- **Statut** : Proposé (à valider par revue humaine). Tous les arbitrages sont « NOUVEAU, à valider ».
- **Date** : 2026-12-20
- **Rôle** : Architecte (`docs/ai/agents/architecte.md`). Sortie Markdown uniquement.

## Contexte

Le Hub sait lire tout le cluster, pas en copier une partie. Le mainteneur veut pouvoir récupérer chez soi un album présent sur un autre membre et absent de sa bibliothèque, avec un aperçu avant copie.

Contraintes :
- le Hub ne stocke aucune musique, et l'API OpenSubsonic n'a pas d'envoi de fichiers : écrire dans la bibliothèque d'un membre passe forcément par le système de fichiers ;
- les clients Subsonic n'ont pas de bouton « rapatrier » ;
- invariant §2 : le Hub n'élargit jamais le périmètre partagé d'un membre ;
- invariant §3 : la lecture chez le membre passe par son compte de service.

**Juridique.** `architecture.md` §6 donne pour option défendable un catalogue partagé avec lecture limitée à ses propres fichiers. Copier durablement les fichiers d'un tiers hors du cercle domestique expose davantage que le streamer. À accepter explicitement avant d'implémenter.

## Décision proposée

Une **commande CLI**, lancée par l'administrateur, sans rien ajouter à la façade :

```
subnet fetch <membre.idAlbum> --dest <dossier>           # aperçu, n'écrit rien
subnet fetch <membre.idAlbum> --dest <dossier> --apply   # copie
```

1. La liste des morceaux est lue chez le membre (`getAlbum`), source de vérité.
2. Chaque fichier est obtenu par `download` (noyau 1.13+, fichier original, sans transcodage) avec le compte de service. Si le membre refuse, la commande échoue : aucun repli sur `stream`.
3. Destination : `<dossier>/<artiste>/<album>/<disque>-<piste> - <titre>.<ext>`. Les noms venant d'un autre serveur, chaque composant est assaini (pas de séparateur ni de `..`).
4. Rien n'est écrasé. Un fichier est écrit sous un nom temporaire puis renommé ; un échec ne laisse pas de fichier partiel.
5. Le membre de destination découvre les fichiers par son propre scan ; le Hub les indexe au scan suivant.

`--dest` est la racine musicale du membre de rattachement, accessible depuis la machine qui exécute la commande (locale ou montée).

**« Déjà chez nous ».** En première version, l'aperçu signale les morceaux dont le groupe de réconciliation contient une occurrence sur le membre de rattachement de l'utilisateur désigné ; ils ne sont pas copiés. La réconciliation actuelle ignore la durée : des versions différentes (live, radio) peuvent être confondues. L'aperçu doit donc montrer les morceaux écartés, et la durée devrait entrer dans l'heuristique avant de s'y fier.

## Conséquences

- Aucun stockage ni endpoint nouveau côté Hub ; aucune évolution du schéma SeaORM.
- Le Hub (ou la machine du CLI) doit avoir accès en écriture au dossier de destination : déploiement à documenter.
- Le compte de service du membre source doit avoir le droit de téléchargement.
- Pas de reprise d'un fichier interrompu en première version : relancer la commande saute les fichiers déjà complets.

## Alternatives écartées

- **Interface web du Hub** : une interface, des droits et un suivi des tâches à créer. À revoir si la CLI ne suffit pas.
- **Déclenchement par une action détournée d'un client** (favori, playlist spéciale) : change le sens d'une écriture Subsonic (ADR 0005).
- **Outil hors Subnet** : il devrait refaire la détection de ce qui existe déjà, que seul l'index du Hub connaît.

## Vérification des invariants

Aucun n'est modifié. Périmètre : seul ce que le compte de service peut télécharger. Credentials finaux : non utilisés. Le relais audio est inchangé. Couplage : `getAlbum` et `download` de la spec uniquement.

## Questions ouvertes

1. Le risque juridique est-il accepté, et pour quels membres ?
2. La machine qui lance la commande a-t-elle accès au dossier musical de destination ?
3. Une CLI suffit-elle, ou faut-il un bouton pour les autres utilisateurs ?
