# Invariants — `docs/ai/invariants.md`

À déposer dans le repo. Chaque invariant doit indiquer son mode de contrôle (compilation / test dédié / revue humaine) pour que l'agent architecte sache qu'il ne peut pas les changer et que l'auditeur sache lesquels sont vérifiés automatiquement.

## 1. Identité et IDs

- **IDs composés avec provenance** : `hub.membre.idLocal`, extensible à des chaînes plus longues (`hub.agregateur.membre.idLocal`). Toujours des newtypes Rust, jamais de `String` brutes. *Contrôle : compilation.*
- **Un ID n'est valable que dans son contexte** : un `idLocal` ne circule jamais sans sa provenance ; pas d'ID « nu » dans les réponses API, les logs ou la base. *Contrôle : revue + types.*
- **Stabilité** : l'ID d'une entrée d'index ne change pas entre deux scans tant que le MBID ne change pas. *Contrôle : test dédié.*

## 2. Topologie du cluster

- **Manifeste acyclique**, profondeur bornée (~3 max). *Contrôle : test au chargement.*
- **`allowNested: false` en v1** : un agrégateur ne peut pas être membre d'un autre agrégateur ; toute tentative est rejetée au chargement du manifeste, pas en silence. *Contrôle : test de rejet + revue.*
- **Un manifeste non signé ou à signature invalide est intégralement rejeté** : aucun membre n'est chargé « à titre indicatif ». *Contrôle : test dédié.*
- **Le périmètre d'un membre est défini par lui-même** : le Hub ne peut jamais élargir le périmètre partagé d'un membre. *Contrôle : revue humaine.*

## 3. Sécurité et confiance

- **Jeton HMAC court** (TTL minutes, scope contenu/utilisateur) : jamais de jeton perpétuel, jamais dans les logs, comparaison en temps constant. *Contrôle : tests + auditeur.*
- **Jamais de retransmission des credentials finaux** : les permissions passent par des comptes de service à chaque niveau. *Contrôle : revue (auditeur).*
- **Le relais ne sert que des membres déclarés** dans le manifeste vérifié : pas d'open proxy. *Contrôle : test dédié + auditeur.*
- **Le secret HMAC du Hub n'est jamais exposé à un membre**, même agrégateur. *Contrôle : revue (auditeur).*

## 4. Compatibilité et dégradation

- **Noyau garanti : API Subsonic 1.13+** : le Hub fonctionne même si tous les membres sont au noyau minimal. *Contrôle : tests d'intégration.*
- **Dégradation propre par capacités** : une capacité non annoncée par `getOpenSubsonicExtensions` n'est jamais appelée ; son absence réduit la requête, ne la fait pas tomber. *Contrôle : tests + revue.*
- **Pas de couplage hors spec** : aucune dépendance aux détails d'implémentation d'un serveur membre (Navidrome inclus). *Contrôle : revue (architecte + auditeur).*

## 5. Index global

- **Pivot MBID prioritaire** : le fallback heuristique (titre/artiste/année) est un mode dégradé, tracé comme tel. *Contrôle : revue + analyste.*
- **Une entrée d'index pointe toujours vers un membre vivant connu du registre** : pas d'entrées orphelines persistantes après départ d'un membre. *Contrôle : test dédié.*
- **L'index est un cache, pas une source de vérité** : toute divergence avec le membre se tranche en faveur du membre (rescan). *Contrôle : revue.*

## 6. Flux audio

- **302 signée par défaut, relais uniquement en repli** : le relais est une exception par membre/requête (NAT), jamais un comportement par confort. *Contrôle : revue + métriques.*
- **Un fallback de routeur ne change jamais la sémantique de la requête** : même contenu, même utilisateur, même scope. *Contrôle : test dédié.*

## 7. Conventions de code

- `cargo fmt --check && cargo clippy -- -D warnings && cargo test` passe toujours. *Contrôle : CI.*
- Pas de `unwrap()` hors tests ; erreurs typées, pas de `Box<dyn Error>` dans l'API publique des briques. *Contrôle : clippy + revue.*