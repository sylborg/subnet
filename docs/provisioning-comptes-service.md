# Provisioning des comptes de service (issue #20 / E3)

Chaque membre du cluster expose au Hub **un compte de service dédié, en
lecture seule, à périmètre réduit** (la bibliothèque partagée). Le Hub
s'authentifie auprès de chaque membre avec ce compte ; les credentials des
utilisateurs finaux ne sont **jamais** retransmis à un membre
(`docs/ai/invariants.md:21`, invariant §3).

## Déclaration dans le manifeste

Par membre : `service_user` + `credential` (référence d'environnement,
jamais de secret en clair) — `src/registry/manifest.rs:85-91` ; exemple
concret : `manifest.example.json`.

```json
{
  "id": "navidrome-maison",
  "url": "https://nd.example.tld",
  "transport": "relay",
  "service_user": "subnet",
  "credential": { "type": "api_key", "env": "SUBNET_MEMBER_NAVIDROME_MAISON_API_KEY" }
}
```

Le secret est résolu depuis l'environnement au chargement, jamais loggué
ni stocké en clair — `src/registry/manifest.rs:187-193`. Le manifeste est
signé (HMAC) avant déploiement : `subnet manifest sign/verify`
(`manifest.example.json`, `config.example.toml`).

## Par type de serveur membre

### Navidrome (OpenSubsonic de référence)
1. Créer un utilisateur dédié `subnet` (Settings → Users), **rôle lecture**
   sur la bibliothèque partagée uniquement.
2. Récupérer son **API key** (Settings → API keys de ce compte) —
   l'extension `apiKeyAuthentication` est annoncée par le serveur
   (`getOpenSubsonicExtensions`).
3. Manifeste : `"credential": { "type": "api_key", "env": "…_API_KEY" }` avec
   `export SUBNET_MEMBER_…_API_KEY='<clé>'` dans l'environnement du Hub.

### Subsonic pur (et Airsonic-Advanced)
1. Créer un utilisateur dédié `subnet`, bibliothèque partagée en lecture.
2. Manifeste : `"credential": { "type": "password", "env": "…_PASSWORD" }`
   — le Hub s'authentifie en token legacy `u`/`s`/`t` calculé côté Hub
   (`src/registry/member.rs`, `from_manifest_password_vers_token_legacy`).
3. Aucun `apiKey` n'est possible : le serveur ne connaît pas
   l'extension `apiKeyAuthentication`.

### Gonic (et membres derrière NAT)
1. Créer un utilisateur dédié `subnet` (admin du Gonic), mot de passe dédié.
2. Manifeste : `"credential": { "type": "password", "env": "…_PASSWORD" }`,
   `"transport": "relay"` — **seul transport accepté en v1** (issue #58 /
   SEC-N5 : le mode `direct` / 302 est refusé au chargement du manifeste,
   car l'URL de la 302 embarquerait le credential du compte de service ;
   en v1 tout le flux est relayé via le Hub) — `manifest.example.json`.

## Ce que le Hub ne fait jamais

- **Jamais de retransmission des credentials finaux** (`u`/`s`/`t`/`p`/
  `apiKey` du client) vers un membre : paramètres réservés filtrés à
  `src/facade/proxy.rs:35-37` (`RESERVED_PARAMS`, incluant `p` depuis
  l'issue #70), test `tests/d9_no_p_forward.rs`.
- **Aucune trace de credential dans les logs/URLs** : secrets résolus
  depuis l'env et jamais loggués (`src/registry/manifest.rs:187-193`) ;
  les erreurs HTTP sont assainies de leur URL (query comprise) à la
  conversion — `src/client/mod.rs:66`, `src/error.rs:39` (`without_url`);
  les réponses d'erreur de la facade sont génériques côté client
  (`src/error.rs:44-99`). Tests : `tests/a5_subsonic_member.rs`
  (`client_error_never_contains_url_or_api_key`,
  `facade_error_response_does_not_leak_service_credentials`),
  `tests/b1_manifest.rs` (`credentials_resolus_depuis_env_et_jamais_loggues`),
  `tests/e3_comptes_service.rs`.
- L'authentification facade accepte `apiKey` ou legacy `u`+`s`/`t` ou
  `u`+`p` (hex, préfixe `enc:`) — `src/identity/mod.rs:104-131` — mais seul
  le compte de service part vers les membres.

## Rotation / révocation

Révoquer le compte côté serveur, puis mettre à jour la variable
d'environnement et re-signer le manifeste (`subnet manifest sign`) :
aucun redémarrage des membres n'est nécessaire.
