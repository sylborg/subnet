# Audit sécurité : contre-expertise du rapport du 2026-12-06 (routeur de flux)

- **Rôle** : `docs/ai/agents/auditeur-securite.md`. Lecture seule, aucune correction de code.
- **Objet** : confronter `docs/reports/security/2026-12-06-audit.md` (dit « rapport initial ») au code de la branche `agent/auditeur-securite/audit-routeur-flux` (base `34bd5db`). Chaque constat est confirmé, requalifié ou infirmé, et les constats manquants sont ajoutés.
- **Périmètre** : celui du rapport initial (`src/stream/`, `src/facade/router.rs`, `src/client/`, `src/registry/`, `src/config.rs`, `src/identity/`, `src/domain.rs`), plus `src/error.rs`, `src/app.rs`, `src/index/scan.rs`, `src/index/store.rs`, `src/main.rs`, sources des crates dans `~/.cargo/registry`.
- **Méthode** :
  - relecture ligne à ligne ;
  - lecture des sources des dépendances (reqwest 0.12.28, curve25519-dalek 4.1.3, ed25519-dalek 2.2.0, sqlx-sqlite 0.8.6) ;
  - `cargo audit` relancé (cargo-audit, advisory-db 1617 advisories, 248 crates) et `cargo update --dry-run` ;
  - **une reproduction locale** (N1), dans un crate jetable hors du dépôt, contre `127.0.0.1:9` (port fermé), supprimé ensuite ;
  - consultation de la spec OpenSubsonic `apiKeyAuthentication` (https://opensubsonic.github.io/docs/extensions/apikeyauth/).
  - Aucun appel vers un membre réel.

## Synthèse

Le rapport initial est **globalement fondé sur le constat principal** : la facade ne fait aucune authentification (C1, critique, confirmé et aggravé). En revanche :

1. **Il rate une fuite de secret avérée et reproduite (N1, élevée).** L'`apiKey` du compte de service se retrouve en clair **dans les réponses d'erreur envoyées aux clients anonymes** et **dans les logs**. Son point sain « Aucun secret loggué aujourd'hui » est donc **faux**.
2. **Il se trompe de vecteur SSRF (C2).** Le scénario « manifeste malicieux » n'est pas atteignable : aucun manifeste externe n'est jamais chargé. Le SSRF réel passe par les **redirections HTTP suivies automatiquement par reqwest** pendant un relais (N2).
3. **Il surévalue plusieurs constats.**
   - C3 : l'injection reste confinée à l'origine du membre et l'URL ne porte aucun credential.
   - D1 : le backend AVX-512 n'est pas compilé sur toolchain stable.
   - D2 : le vecteur est local.
   - C5 et C6 : latents tant que `verify` n'est appelé nulle part.
4. **Deux remédiations sont fausses.**
   - D1 et D2 : `cargo update` ne corrige ni l'un ni l'autre, il faut des montées de version majeures dans `Cargo.toml`.
   - C7 : la spec OpenSubsonic **ne définit aucun header** pour l'apiKey. Recommander le header `x-open-subsonic-api-key` « (spec OpenSubsonic) » est inexact, et ce header hors spec **aggrave** N2.
5. **Une quinzaine de références `fichier:ligne` sont inexactes**, surtout dans `src/client/mod.rs` (décalage d'environ 150 lignes).

| Sévérité (révisée) | Constats |
|---|---|
| Critique | C1 |
| Élevée | N1 (nouveau), N2 (remplace C2) |
| Moyenne | C4, C10 (relevé), N3 (nouveau) |
| Faible | C2 résiduel, C3 (abaissé), C5 (abaissé), C6 (abaissé), C7, C8, C9, D1 (abaissé), D2 (abaissé), N4 (nouveau), N5 (nouveau) |

### Tableau de confrontation

| Rapport initial | Verdict | Sévérité initiale → révisée | Motif |
|---|---|---|---|
| C1 Pas d'auth sur `/rest/stream`, `/rest/download` | **Confirmé, aggravé** | Critique → Critique | Voir C1 : énumération triviale via `search3`, `u` falsifiable, `IdentityManager` jamais consulté |
| C2 SSRF via `member.url` (config ou manifeste) | **Vecteur infirmé, autre vecteur réel** | Élevée → Faible (résiduel) + N2 Élevée | Le manifeste est seulement auto-généré depuis la config ; `SignedManifest::verify` n'est appelé nulle part. Écrire la config, c'est déjà être administrateur. |
| C3 Injection d'URL dans la 302 | **Confirmé, impact surévalué** | Élevée → Faible | Le préfixe `{member.url}/rest/stream/` fige l'origine. L'URL ne porte aucun credential et l'attaquant peut forger la même URL lui-même. |
| C4 `verify` jamais appelé | **Confirmé** | Moyenne → Moyenne | Le scénario de « rejeu » est sans gain : aucun membre ne lit `subnetToken`. Le vrai risque est la fausse assurance, et la tentation de « réparer » le mode direct en y mettant les credentials du compte de service (voir N5). |
| C5 Collision du payload HMAC | **Confirmé, latent** | Moyenne → Faible | Non exploitable tant que C4 n'est pas corrigé. Aggravé par `u`, contrôlé par l'attaquant (voir C5). |
| C6 TTL non borné | **Confirmé, latent** | Moyenne → Faible | Même dépendance à C4. Le rapport manque un panic sur TTL énorme et l'acceptation d'un secret vide ou nul. |
| D1 RUSTSEC-2026-0620 curve25519-dalek | **Advisory confirmé, code vulnérable non compilé** | Élevée → Faible | Backend AVX-512 derrière `cfg(nightly)` ; toolchain stable. Remédiation `cargo update` impossible. |
| D2 RUSTSEC-2026-0459 libsqlite3-sys | **Advisory confirmé, vecteur local** | Moyenne → Faible | Exige qu'un tiers écrive `subnet.db` et son `-wal`. Remédiation `cargo update` impossible. |
| C7 apiKey et jeton en query | **Constat confirmé, remédiation fausse** | Faible → Faible | La spec impose `apiKey` en query et ne définit aucun header. |
| C8 `Debug` sur les secrets | **Confirmé** | Faible → Faible | |
| C9 Recopie de tous les headers amont | **Confirmé** | Faible → Faible | |
| C10 `/notify` non authentifié | **Confirmé, sous-évalué** | Faible → Moyenne | Amplification non authentifiée vers **tous** les membres, scans concurrents sans limite |
| Point sain « aucun secret loggué » | **Infirmé** | → N1 | |
| Point sain « signature de manifeste vérifiable » | **Sans portée** | | `verify` existe mais n'est jamais exécuté |
| Point sain « relais limité aux membres du registre » | **Nuancé** | → N2 | Vrai pour l'URL initiale, faux après redirection |

## Constats par sévérité

### Critique

#### C1 (confirmé, aggravé) — Facade sans authentification : relais anonyme via le compte de service, énumération du catalogue
- **Fichiers** :
  - `src/facade/router.rs:21-33` : aucune couche d'auth sur les routes ;
  - `src/facade/router.rs:98` : `HubUser` pris tel quel dans `u`, valeur par défaut `"anonymous"` ;
  - `src/stream/router.rs:70-81` et `src/stream/relay.rs:16-23` : relais avec le compte de service ;
  - `src/identity/mod.rs:48-54` : `account_for` **n'est appelé nulle part** dans `src/` (vérifié par grep).
- **Aggravation non relevée** : `search3` est lui aussi anonyme (`src/facade/router.rs:26, 47-65`). Il sérialise `member` et `local_id` de chaque entrée (`src/index/model.rs:20-30`, `Serialize` dérivé), ce qui donne directement les `membre.idLocal` nécessaires à C1. L'énumération est triviale, pas une recherche à l'aveugle. Avec N3, un seul appel suffit à tout lister.
- **Scénario** : `curl 'http://hub:4533/rest/search3?query=&songCount=-1'` renvoie tous les IDs. Ensuite, `curl 'http://hub:4533/rest/stream?id=gonic-ami.<idLocal>'` renvoie le flux complet sans credential (OWASP A01).
- **Correction recommandée** : identique au rapport initial (auth Subsonic `u/s/t` ou `apiKey` sur tous les `/rest/*`, résolution par `IdentityManager::account_for`, refus si aucun mapping), en y ajoutant `search3` et tous les endpoints futurs. Le `u` non authentifié ne doit jamais servir d'identité.

### Élevée

#### N1 (nouveau) — L'apiKey du compte de service fuit vers les clients anonymes (réponse 502) et vers les logs
- **Fichiers** :
  - `src/client/mod.rs:207-215` : l'apiKey est ajoutée à la query (`base_query` puis `src/client/auth.rs:60`), puis `req.send().await?` ;
  - toute erreur de transport devient `ClientError::Http(reqwest::Error)` (`src/client/mod.rs:45-46`) ;
  - le `Display` de `reqwest::Error` ajoute `for url (<URL complète, query comprise>)` (`reqwest-0.12.28/src/error.rs:267-269`) ;
  - `src/error.rs:38` : `subsonic::failed(code, &self.to_string())` renvoie ce texte **au client** ;
  - logs : `src/index/scan.rs:35`, `src/registry/health.rs:31`, `src/app.rs:69, 81` (`error = %e`).
- **Reproduction** (crate jetable hors dépôt, reqwest =0.12.28, requête construite comme `OpenSubsonicClient::binary` vers `127.0.0.1:9`, port fermé) :
  ```
  client OpenSubsonic : transport : error sending request for url (http://127.0.0.1:9/rest/stream?v=1.16.1&c=subnet%2F0.1.0&f=json&apiKey=SECRET-SERVICE-KEY&id=42)
  ```
- **Scénario d'exploitation** : un membre `relay` (derrière NAT, donc souvent injoignable par nature) est momentanément hors ligne, ou sa connexion TLS échoue. Un client anonyme envoie `GET /rest/stream?id=gonic-ami.1` (C1). Le corps JSON de la 502 contient l'`apiKey` du compte de service, qui donne accès à **toute** l'API du membre dans le périmètre de ce compte, pas seulement au flux. Côté logs, chaque échec de scan ou de santé écrit la clé de **chaque** membre, ce que `AGENTS.md` interdit (« logs de secrets »). Cela viole aussi l'invariant §3 et le point 4 du rôle (« fuite impossible des credentials du compte de service vers le client final »).
- **Correction recommandée** :
  - ne jamais renvoyer au client le `Display` d'une erreur interne : message générique et code Subsonic, détail uniquement dans les logs ;
  - retirer l'URL des erreurs reqwest avant tout affichage (`reqwest::Error::without_url`, `reqwest-0.12.28/src/error.rs:88`) ;
  - test dédié : membre injoignable, puis vérifier que ni la réponse ni les logs capturés ne contiennent la clé.

#### N2 (nouveau, remplace le vecteur de C2) — SSRF par redirection lors du relais, avec exfiltration vers le client
- **Fichiers** :
  - `src/client/mod.rs:135` : `reqwest::Client::new()`, politique par défaut `Policy::limited(10)` (`reqwest-0.12.28/src/redirect.rs:161-163`), donc les redirections sont suivies, y compris vers d'autres hôtes et vers des IP privées ;
  - `src/client/mod.rs:244-247` : la réponse finale est renvoyée telle quelle ;
  - `src/facade/router.rs:117-127` : le corps est streamé au client ;
  - `src/client/auth.rs:67` : header hors spec `x-open-subsonic-api-key`, que reqwest **ne retire pas** lors d'une redirection vers un autre hôte (seuls `Authorization`, `Cookie`, `Proxy-Authorization` et `WWW-Authenticate` le sont : `reqwest-0.12.28/src/redirect.rs:239-251`).
- **Scénario d'exploitation** : un membre malveillant ou compromis, ou un MITM si son URL est en `http://` (rien n'impose `https`, `src/config.rs:52-62`), répond à `GET /rest/stream?...` par `302 Location: http://169.254.169.254/latest/meta-data/iam/security-credentials/` ou `http://127.0.0.1:<port admin>/`. Le Hub suit la redirection, y transmet l'apiKey dans le header, et streame la réponse au client anonyme (C1). Dans un cluster « à confiance préétablie » (`docs/ai/architecture.md:14`), un serveur d'ami compromis suffit (OWASP A10).
- **Correction recommandée** :
  - `redirect::Policy::none()` pour les appels Hub→membre, ou une politique personnalisée qui n'accepte que la même origine que `member.url` ;
  - imposer `https` à la validation de la config ;
  - refuser les adresses loopback, privées et link-local à la résolution ;
  - supprimer le header hors spec (voir C7) ;
  - test dédié : un mock membre qui redirige vers `127.0.0.1:<autre port>` provoque un refus.

### Moyenne

#### C4 (confirmé) — `StreamToken::verify` n'est jamais appelé
- **Fichiers** : `src/stream/token.rs:42-70` (aucun appel dans `src/` : grep `verify(` ne trouve que `src/registry/manifest.rs:79`, qui est la vérification ed25519, elle-même jamais appelée) ; `src/stream/router.rs:58`.
- **Correction de l'analyse** : le « rejeu » décrit par le rapport initial ne rapporte rien, car aucun membre n'interprète `subnetToken`. Le jeton ne protège rien et ne donne rien non plus. Le risque réel est double :
  1. une fausse assurance (C5 et C6 en découlent) ;
  2. le mode direct est **fonctionnellement cassé**. La 302 vise la forme non canonique `/rest/stream/{id}`, que le client lui-même documente comme hors spec (`src/client/mod.rs:331`), et ne porte aucun credential accepté par le membre. Voir N5 pour le risque que crée sa réparation.
- **Correction recommandée** : la même que le rapport initial (choisir et implémenter le vérifieur), en traitant le mode direct comme non fonctionnel tant que ce n'est pas fait.

#### C10 (confirmé, relevé de faible à moyenne) — `POST /notify` non authentifié : amplification vers tous les membres
- **Fichiers** : `src/facade/router.rs:31, 110-114` ; `src/app.rs:76-84` (un `tokio::spawn` de `scan_all` par appel, sans limite de concurrence ni dédoublonnage).
- **Requalification** : au-delà d'un DoS du Hub, chaque requête anonyme provoque N requêtes sortantes, une par membre. Le Hub devient un **amplificateur contre les serveurs des membres**. L'amplification croîtra fortement avec J1 (parcours complet du catalogue, TODO `src/index/scan.rs:22-23`).
- **Correction recommandée** : authentification et signature de `/notify` par membre (le membre notifiant ne déclenche que **son** rescan), un seul scan en cours par membre, et limitation de débit.

#### N3 (nouveau) — `search3` sans borne : `songCount=-1` déverse tout l'index
- **Fichiers** : `src/facade/router.rs:52-61` (`parse` accepte tout `i64`) ; `src/index/store.rs:96, 101` (`LIMIT ?` lié tel quel : en SQLite, une limite négative signifie « pas de limite ») ; `search` sans échappement des jokers LIKE (`src/index/store.rs:90`).
- **Scénario** : `GET /rest/search3?query=&songCount=-1`, en anonyme (C1), renvoie tout le catalogue fédéré avec les IDs en une requête. Avec un gros cluster, c'est aussi un DoS mémoire du Hub, puisque tout est chargé dans un `Vec` (`fetch_all`, `src/index/store.rs:102`).
- **Correction recommandée** : borner chaque compteur dans `[0, max]` côté facade (valeur par défaut de la spec : 20) ; test dédié.

### Faible

#### C2 résiduel — `member.url` non validée à la configuration
- **Fichiers** : `src/config.rs:52-62` ; `src/registry/manifest.rs:37-60` (manifeste construit **uniquement** depuis la config locale) ; `SignedManifest::verify` (`src/registry/manifest.rs:72-82`) n'est jamais appelé.
- **Requalification** : le scénario du rapport initial exige d'écrire `config.toml`, c'est-à-dire d'être déjà administrateur du Hub, et le chemin « manifeste signé par un pair compromis » n'existe pas dans le code. Durcissement à prévoir avant tout chargement de manifeste externe. Le SSRF exploitable est N2.

#### C3 (confirmé, abaissé d'élevée à faible) — `id.local` non encodé dans l'URL de la 302
- **Fichiers** : `src/stream/router.rs:59-62` ; `src/domain.rs:40-52`.
- **Requalification** : l'injection est réelle (axum décode `%3F` en `?` dans `Path`), mais l'URL commence toujours par `{member.url}/rest/stream/`. L'origine ne peut pas être changée : ce n'est pas une redirection ouverte. L'URL ne contient aucun credential et l'attaquant peut la forger lui-même. La sévérité deviendrait élevée si l'URL venait à porter des credentials (voir N5).
- **Correction recommandée** : celle du rapport initial (encodage, ou `id` en query selon la forme canonique de la spec).

#### C5 (confirmé, latent) — Collision du payload HMAC
- **Fichiers** : `src/stream/token.rs:23-31, 50-59`.
- **Complément** : le champ `user` vient directement de `u`, **contrôlé par l'attaquant** et non authentifié (`src/facade/router.rs:98`). Un `.` dans `u` décale à lui seul les champs lors de l'analyse par `rsplitn(4, '.')`. Le rapport initial cite `HubUser` sans signaler que ce champ est contrôlé de l'extérieur. Non exploitable tant que C4 n'est pas corrigé ; **à corriger avant de câbler `verify`**.

#### C6 (confirmé, latent) — TTL non borné, et compléments
- **Fichiers** : `src/stream/token.rs:61-63` ; `src/config.rs:52-62` ; `src/stream/router.rs:55-56`.
- **Compléments non relevés** :
  1. `self.ttl.as_secs() as i64` puis `OffsetDateTime + Duration` (`src/stream/router.rs:55-56`) : un `stream_token_ttl_secs` au-delà de la plage de `time` (environ 2,5·10¹¹ s) fait **paniquer** chaque requête de flux direct ;
  2. `stream_secret_bytes` accepte un secret vide (`"hex:"`) ou nul (`src/config.rs:78-84`), et l'exemple livre un secret entièrement à zéro (`config.example.toml:15`).
- **Correction recommandée** : valider le TTL à la configuration (≤ 3600) et rejeter un secret de moins de 32 octets ou entièrement nul.

#### C7 (constat confirmé, remédiation corrigée) — apiKey en query
- **Fichiers** : `src/client/auth.rs:18-21, 60, 67`.
- **Correction de la remédiation** : la spec OpenSubsonic `apiKeyAuthentication` définit **uniquement** le paramètre de query `apiKey=<api key>` et aucun header. Le header `x-open-subsonic-api-key` est donc **hors spec**, ce qui contredit l'invariant « pas de couplage hors spec » (`docs/ai/invariants.md` §4). Le commentaire `auth.rs:19-20` justifie d'ailleurs ce choix par le comportement de Navidrome. Ce header aggrave N2. Recommandation : **supprimer le header** et garder la query, qui est la seule forme conforme. Atténuer par `https` obligatoire et par l'absence d'URL dans les erreurs et les logs (N1).

#### C8 (confirmé) — `Debug` dérivé sur des structures portant des secrets
- **Fichiers (lignes corrigées)** : `src/config.rs:10, 31` ; `src/registry/member.rs:20` ; `src/identity/mod.rs:17` ; `src/client/auth.rs:10`.

#### C9 (confirmé) — Le relais recopie tous les headers amont
- **Fichier** : `src/facade/router.rs:121-123`. Correction inchangée (allowlist).

#### D1 (advisory confirmé, abaissé d'élevée à faible) — RUSTSEC-2026-0620, curve25519-dalek 4.1.3
- **Preuve de non-atteignabilité** : le backend AVX-512 n'est sélectionnable que sous `#[cfg(all(curve25519_dalek_backend = "simd", nightly))]` (`curve25519-dalek-4.1.3/src/backend/mod.rs:56`). `nightly` n'est émis que sur un compilateur nightly (`build.rs:38-44`), or la toolchain est `rustc 1.100.1` stable. De plus, le Hub ne fait que **signer** son propre manifeste et ne vérifie jamais de manifeste externe.
- **Correction de la remédiation** : `cargo update` **ne peut pas** corriger. `ed25519-dalek 2.2.0` exige `curve25519-dalek = "4"` (`ed25519-dalek-2.2.0/Cargo.toml:137-138`), alors que le correctif est en `>= 5.1.0`, et `cargo update --dry-run` ne propose rien. Il faut une montée de version majeure d'`ed25519-dalek` dans `Cargo.toml`, ce qui relève d'une décision humaine (`AGENTS.md`, Cargo.lock). En attendant, interdire les builds nightly avec `--cfg curve25519_dalek_backend="simd"`.

#### D2 (advisory confirmé, abaissé de moyenne à faible) — RUSTSEC-2026-0459 / CVE-2026-119375, libsqlite3-sys 0.30.1
- **Requalification** (texte de l'advisory, `~/.cargo/advisory-db/crates/libsqlite3-sys/RUSTSEC-2026-0459.md`) : vecteur **local** (`AV:L`), qui exige qu'un tiers moins fiable ait écrit la base **et** son fichier `-wal`. Le Hub n'ouvre que son propre `subnet.db` : il faudrait déjà un accès en écriture à son répertoire.
- **Correction de la remédiation** : `sqlx-sqlite 0.8.6` fixe `libsqlite3-sys = "0.30.1"` (`sqlx-sqlite-0.8.6/Cargo.toml:81-82`). `cargo update` ne corrige donc rien ; il faut faire monter `sqlx` dans `Cargo.toml` (décision humaine). Vérifier aussi la compatibilité MSRV : `libsqlite3-sys 0.39` déclare Rust 1.88.

#### N4 (nouveau) — Aucun timeout sur les appels Hub→membre
- **Fichiers** : `src/client/mod.rs:135` (`reqwest::Client::new()`, aucun `timeout` ni `connect_timeout`) ; `src/registry/mod.rs:70-73` (`refresh_health` garde le verrou **en écriture** du registre pendant des pings séquentiels sans timeout) ; `src/main.rs:36`.
- **Scénario** : un membre qui accepte la connexion TCP sans jamais répondre bloque indéfiniment le démarrage du Hub (`refresh_health` avant `serve`). Pendant le service, chaque relais vers ce membre immobilise une connexion client sans limite.
- **Correction recommandée** : timeouts de connexion et de lecture sur le client ; pas de verrou en écriture conservé pendant les appels réseau.

#### N5 (nouveau, risque de conception) — Réparer le mode direct exposerait les credentials du compte de service
- **Fichiers** : `src/client/mod.rs:250-260, 359-362` (`signed_url` / `stream_url` : URL avec `u`, `s`, `t` du compte de service en query, conçue « pour redirection 302 ») ; `src/stream/router.rs:59-62`.
- **Scénario** : le mode direct ne fonctionne pas aujourd'hui (C4). La correction la plus courte serait de renvoyer `member.client().stream_url(id)` dans la 302. Cela remettrait à **chaque client final** un token rejouable du compte de service, en violation de l'invariant §3 et du point 4 du rôle. Combiné à C3, ce credential deviendrait redirigeable vers d'autres chemins du membre.
- **Recommandation** : refuser explicitement ce chemin en revue. Le mode direct exige un vérifieur côté membre (C4) ou le relais.

## Points sains (avec preuve)

Repris du rapport initial après vérification :
- **Comparaison HMAC en temps constant** : `mac.verify_slice` (`src/stream/token.rs:48`, et non `:42`).
- **Rejet de l'imbrication en v1** : `src/config.rs:53-57` et `src/registry/manifest.rs:39-43`.
- **TLS reqwest** : `rustls-tls`, aucun `danger_accept_invalid_certs` (`Cargo.toml:14`, et non `:17-18`). Attention : rien n'impose `https` (N2).
- **`Range` transmis via `reqwest::header`** : `src/client/mod.rs:212-214` (et non `:193`).
- **`id` du relais encodé en query** : `src/client/mod.rs:333` (et non `:186`).
- **Pas d'`unwrap()` hors tests dans `src/stream/`** : confirmé (les `expect` HMAC ne peuvent pas échouer).
- **Tests sans appel réseau réel** : confirmé pour `tests/client_mock.rs`.
- **Requêtes SQL paramétrées** : `src/index/store.rs:44-105`, pas d'injection SQL (seuls les jokers LIKE ne sont pas échappés, N3).

Points sains du rapport initial **retirés ou nuancés** :
- « Aucun secret loggué aujourd'hui » : **faux** (N1).
- « Signature de manifeste vérifiable et rejet propre » : le code de `verify` est correct mais **n'est jamais exécuté**. Ce n'est pas un contrôle en place.
- « Le relais ne sert que des membres du registre » : vrai pour la requête initiale, **faux après redirection** (N2).

### Références `fichier:ligne` erronées dans le rapport initial
`src/client/mod.rs:184-190` (en réalité 200-248 et 332-334), `:186` (333), `:193` (212-214) ; `Cargo.toml:17-18` (14) ; `src/domain.rs:47-57` (40-52) ; `src/config.rs:56-66` (52-62), `:57-60` (53-57), `:11` (10) ; `src/registry/member.rs:31-43` (34-46), `:18` (20) ; `src/identity/mod.rs:18` (17) ; `src/stream/token.rs:42` (48), `:46-71` (42-70).

## Non évalués

- **Comportement des membres réels face à une redirection ou à `subnetToken`** : non testé (interdiction d'appels réels). N2 est démontré par lecture des sources de reqwest, pas par exécution.
- **Détails de RUSTSEC-2026-0620** au-delà du titre et de la version corrigée : la non-atteignabilité repose sur le `cfg(nightly)` du code 4.1.3, pas sur le texte de l'advisory.
- **Fuzzing** de `ComposedId` et `StreamToken` : non réalisé.

## Issues créées

Le 2026-12-07, après re-confirmation des constats par relecture du code et accord du propriétaire du dépôt, les constats de sévérité **critique et élevée** ont été tracés en issues (labels `security`, `audit-2026-12-06`) :

| Issue | Sévérité | Constat |
|---|---|---|
| [#35](https://github.com/sylborg/subnet/issues/35) | Critique | C1 — facade sans authentification : relais anonyme + énumération via `search3` |
| [#36](https://github.com/sylborg/subnet/issues/36) | Élevée | N1 — apiKey du compte de service dans les réponses 502 et les logs |
| [#37](https://github.com/sylborg/subnet/issues/37) | Élevée | N2 — SSRF par redirection suivie lors du relais + header apiKey transmis à l'hôte de redirection |

Les constats de sévérité moyenne/faible restent à tracer (une issue par constat) :

1. C4 (moyenne) — `StreamToken::verify` jamais appelé ; mode direct non fonctionnel.
2. C10 (moyenne) — `/notify` non authentifié : amplification vers tous les membres.
3. N3 (moyenne) — `search3` sans borne (`songCount=-1` déverse tout l'index).
4. C3 (faible) — `id.local` non encodé dans la 302.
5. C5 (faible, bloquant avant de câbler `verify`) — collision du payload HMAC, aggravée par `u`.
6. C6 (faible) — TTL non borné, panic sur TTL énorme, secret HMAC vide ou nul accepté.
7. C7 (faible) — header apiKey hors spec à supprimer (la spec définit seulement la query).
8. C8 (faible) — `Debug` dérivé sur les secrets.
9. C9 (faible) — relais : allowlist des headers.
10. N4 (faible) — aucun timeout Hub→membre ; verrou en écriture du registre conservé pendant les pings.
11. N5 (faible, conception) — interdire `stream_url()` (credentials du compte de service) dans la 302.
12. C2 résiduel (faible) — valider `member.url` (https, IP non internes) avant tout manifeste externe.
13. D1 (faible) — RUSTSEC-2026-0620 : montée majeure d'`ed25519-dalek` (pas de `cargo update` possible).
14. D2 (faible) — RUSTSEC-2026-0459 : montée de `sqlx` (pas de `cargo update` possible).
