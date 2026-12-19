# ADR 0007 — Identifiants numériques pour l'application Subsonic officielle

- **Statut** : Accepté (mainteneur, 2026-12-19)
- **Dépend de** : ADR 0001 (ids composés)

## Contexte

L'application « Subsonic Music Streamer » (4.8) lit les ids comme des entiers longs dans ses suggestions de recherche : sur un id composé `membre.idLocal`, elle se ferme (`NumberFormatException`, journal Android).

## Décision

1. Pour les requêtes `c=android` seulement, la facade remplace chaque id composé des réponses par un numéro, et chaque numéro des requêtes par son id composé (`src/facade/numeric_ids.rs`).
2. La correspondance est persistée dans `id_aliases` (migration m0010) : un numéro attribué ne change plus.
3. À l'intérieur du Hub, les ids restent composés et typés ; les autres clients ne voient aucun changement.

## Conséquences

- **Écart à l'invariant §1** : le numéro ne porte pas la provenance. Il reste sans ambiguïté, car il désigne un seul id composé.
- `id_aliases` n'est pas un cache : supprimer la base change les numéros, et ce que l'application a mémorisé ne correspond plus.
- La table grossit avec les contenus consultés par ce client.

## Alternative écartée

Répondre vide aux seules requêtes de suggestions : il faudrait les deviner d'après leurs paramètres, et toute autre lecture numérique resterait fatale.

## Proposition pour `docs/ai/invariants.md` §1 (à appliquer par le mainteneur)

Ajouter : « Exception : alias numériques pour les clients qui l'exigent (ADR 0007). »
