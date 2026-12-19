# ADR 0006 — Recherche plein texte par index FTS5

- **Statut** : Accepté (mainteneur, 2026-12-19)
- **Dépend de** : ADR 0004 (SeaORM, zéro SQL brut)

## Contexte

`search2`/`search3` filtraient l'index global par `LIKE '%…%'` sur titre, artiste et album : toutes les entrées du type sont relues à chaque recherche. Sur le serveur du mainteneur (environ 250 000 entrées), une recherche prenait plusieurs secondes, nettement plus qu'avec Subsonic.

## Décision

1. Table virtuelle FTS5 `index_fts`, tokenizer `trigram`, à contenu externe sur `index_entries`, tenue à jour par déclencheurs (migration m0009).
2. **Exception à « zéro SQL brut »**, limitée à cette migration et aux filtres `rowid IN (… MATCH ?)`, `+kind`, `+member` (qui imposent le bon plan d'exécution) de `src/index/store/entries.rs`. La requête de l'utilisateur est toujours un paramètre lié.
3. En dessous de 3 caractères (limite du trigramme), repli sur `LIKE`.

## Conséquences

- Même sémantique « contient », la casse étant désormais ignorée aussi hors ASCII.
- La base grossit (ordre de 30 % sur la copie mesurée) et le premier démarrage construit l'index.
- L'index désigne les lignes par leur `rowid` : un `VACUUM` manuel doit être suivi de `INSERT INTO index_fts(index_fts) VALUES ('rebuild')`.
- Les recherches de 1 ou 2 caractères restent aussi lentes qu'avant.

## Proposition pour `AGENTS.md` (à appliquer par le mainteneur)

« **SeaORM** (index, zéro SQL brut hors index plein texte, ADR 0006) ».
