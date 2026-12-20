# ADR 0008 — Rapatrier un album d'un membre vers sa propre bibliothèque

- **Statut** : Accepté par le mainteneur le 2026-12-20 (commande en terminal ; accès au dossier de destination confirmé).
- **Date** : 2026-12-20
- **Rôle** : Architecte (`docs/ai/agents/architecte.md`). Sortie Markdown uniquement.

## Contexte

Le Hub sait lire tout le cluster, pas en copier une partie. Le mainteneur veut pouvoir récupérer chez soi un album présent sur un autre membre et absent de sa bibliothèque, avec un aperçu avant copie.

Contraintes :
- le Hub ne stocke aucune musique, et l'API OpenSubsonic n'a pas d'envoi de fichiers : écrire dans la bibliothèque d'un membre passe forcément par le système de fichiers ;
- les clients Subsonic n'ont pas de bouton « rapatrier » ;
- invariant §2 : le Hub n'élargit jamais le périmètre partagé d'un membre ;
- invariant §3 : la lecture chez le membre passe par son compte de service.

**Juridique.** `architecture.md` §6 donne pour option défendable un catalogue partagé avec lecture limitée à ses propres fichiers. Copier durablement les fichiers d'un tiers hors du cercle domestique expose davantage que le streamer. Le mainteneur a accepté ce risque le 2026-12-20.

## Décision proposée

Une **commande CLI**, lancée par l'administrateur, sans rien ajouter à la façade :

```
subnet fetch <membre.idAlbum | texte> --home <membre> --dest <dossier>   # aperçu, n'écrit rien
subnet fetch <membre.idAlbum> --home <membre> --dest <dossier> --apply   # copie
```

1. La liste des morceaux est lue chez le membre (`getAlbum`), source de vérité.
2. Chaque fichier est obtenu par `download` (noyau 1.13+, fichier original, sans transcodage) avec le compte de service. Si le membre refuse, la commande échoue : aucun repli sur `stream`.
3. Destination : `<dossier>/<artiste>/<album>/<disque>-<piste> - <titre>.<ext>`. Les noms venant d'un autre serveur, chaque composant est assaini (pas de séparateur ni de `..`).
4. Rien n'est écrasé : un nom déjà pris devient `nom (2).ext`. Un fichier est écrit sous un nom temporaire (`.rapatriement`) et n'est renommé qu'une fois entier : le scan du membre ne voit jamais de morceau tronqué.
5. Transfert : quelques essais, avec reprise par `Range` si le serveur la permet (sinon le fichier repart de zéro). La taille reçue est comparée à la taille annoncée (`size`). Un échec définitif supprime le fichier partiel et les dossiers vides créés pour l'occasion.
6. Le dossier de destination est vérifié accessible en écriture avant de commencer, et aucun chemin ne peut en sortir. L'aperçu donne aussi la taille totale et le nombre de morceaux déjà présents.
7. Le membre de destination découvre les fichiers par son propre scan ; le Hub les indexe au scan suivant.

`--dest` est la racine musicale du membre de rattachement, accessible depuis la machine qui exécute la commande (locale ou montée).

**« Déjà chez nous ».** En première version, l'aperçu signale les morceaux dont le groupe de réconciliation contient une occurrence sur le membre `--home` ; ils ne sont pas copiés. La comparaison des durées, nécessaire pour ne pas confondre des versions (live, radio), est un préalable : correctif sur la branche `agent/dev/homonymes`, à intégrer d'abord. L'aperçu montre aussi les morceaux écartés.

## Conséquences

- Aucun stockage ni endpoint nouveau côté Hub ; aucune évolution du schéma SeaORM.
- Le Hub (ou la machine du CLI) doit avoir accès en écriture au dossier de destination : déploiement à documenter.
- Le compte de service du membre source doit avoir le droit de téléchargement.
- Sans empreinte dans la spec, l'intégrité n'est vérifiée que par la taille.
- Relancer la commande saute les fichiers déjà complets.

## Référence étudiée : le projet d'un tiers (`agent-biblio`)

Un petit serveur installé sur la machine distante, piloté par des requêtes signées, qui fournit une empreinte SHA-256 et la reprise des transferts. Le même projet sait aussi rapatrier depuis un simple serveur Subsonic, par `download` avec contrôle de la taille : c'est la voie retenue ici. En sont reprises les idées (aperçu, fichier temporaire, reprise, nettoyage), pas le code (aucune licence).

## Alternatives écartées

- **Un agent sur chaque membre** : apporte l'empreinte SHA-256, mais ajoute un logiciel à installer et exposer chez chaque ami, hors spec OpenSubsonic, contre le principe de surcouche.

- **Interface web du Hub** : une interface, des droits et un suivi des tâches à créer. À revoir si la CLI ne suffit pas.
- **Déclenchement par une action détournée d'un client** (favori, playlist spéciale) : change le sens d'une écriture Subsonic (ADR 0005).
- **Outil hors Subnet** : il devrait refaire la détection de ce qui existe déjà, que seul l'index du Hub connaît.

## Vérification des invariants

Aucun n'est modifié. Périmètre : seul ce que le compte de service peut télécharger. Credentials finaux : non utilisés. Le relais audio est inchangé. Couplage : `getAlbum` et `download` de la spec uniquement.

## Plus tard

Une interface, avec un rangement réglable par l'utilisateur : la logique est dans `src/fetch.rs`, séparée de la commande, et le rangement tient dans la seule fonction `relative_path`.
