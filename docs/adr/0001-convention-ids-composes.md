# ADR 0001 — Convention d'IDs composés avec provenance

- **Titre** : Schéma d'encodage des identifiants sortants du Hub (`membre.idLocal`, extensible multi-niveaux)
- **Statut** : accepté (issue #3, milestone « J1 — Je sers l'index »)
- **Date** : 2026-12

## Contexte

Le Hub agrège plusieurs serveurs membres ; un même contenu (morceau, album)
existe sur plusieurs membres avec des IDs locaux différents. Toute réponse de
la facade doit donc porter un identifiant **avec provenance**, sinon un
`idLocal` « nu » serait ambigu entre membres (invariant `docs/ai/invariants.md` §1).

La topologie v1 est profondeur 1 (`allowNested: false`) : `membre.idLocal`.
L'architecture prévoit des contrats récursifs à profondeur > 1
(`hub.agregateur.membre.idLocal`), à activer uniquement sur cas d'usage réel.

## Décision

Tout identifiant sortant est un [`ComposedId`](../src/domain.rs) encodé sous
forme de chaîne à segments joints par `.` :

```
<chemin...>.<membre>.<idLocal>     — dernier segment = idLocal,
                                    avant-dernier = membre,
                                    le reste = chemin de provenance (Hub, agrégateurs)
```

- **v1** : `membre.idLocal` (ex. `navidrome1.tr-42`), chemin vide.
- **Multi-niveaux (extensible)** : `hub.agregateur.membre.idLocal`.
- Règles : un segment est non vide, sans `.` et sans espace (les IDs natifs
  Subsonic sont `[A-Za-z0-9_-]+`) ; le parsing se fait **depuis la droite** ;
  un segment invalide est rejeté (erreur typée `ParseComposedIdError`).
- Les IDs sont des **newtypes** (`MemberId`, `LocalId`, `ComposedId`), jamais
  de `String` brutes (contrôle : compilation).
- En base, la provenance reste vérifiable : `index_entries` stocke `member`
  et `local_id` dans des colonnes séparées, clé primaire `(member, local_id)` ;
  l'upsert rejette tout segment hors schéma.

## Conséquences

- Round-trip `idLocal ↔ id composé` testé (unitaires + via base SQLite).
- Le schéma est extensible à la profondeur > 1 sans changer le format v1 :
  il suffit de préfixer le chemin de provenance.
- Aucun couplage aux détails d'implémentation des membres : on ne suppose que
  l'absence de `.` dans les IDs natifs, conforme à la spec Subsonic.

## Alternatives écartées

- **UUID/opaque côté Hub** : perd la provenance lisible et complique le
  débogage ; rejeté.
- **Encodage `membre:idLocal` (séparateur `:`)** : les URLs Subsonic
  tolèrent mal `:` dans un segment de path ; `.` est cohérent avec
  l'invariant posé (`hub.membre.idLocal`).
- **Parsing depuis la gauche** (premier segment = membre) : incorrect en
  multi-niveaux (`hub.agregateur.membre.idLocal` serait lu `membre=hub`) ;
  le parsing depuis la droite est retenu.
- **Échappement du `.` dans les segments** : complexité inutile, les IDs
  natifs ne contiennent pas `.` ; un segment invalide est rejeté plutôt
  qu'échappé.
