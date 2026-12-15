# Architecture de Subnet

Décisions tranchées (revue du 2026-12). Ce document est la référence en cas d'arbitrage d'implémentation.

## 1. Positionnement

- **Surcouche, pas de fork** : Subnet ne modifie aucun serveur membre. Il parle l'API OpenSubsonic vers chaque membre (rôle client) et expose une facade OpenSubsonic aux applications finales (rôle serveur).
- **Socle : OpenSubsonic** (extension ouverte de l'API Subsonic, portée par Navidrome), serveur de référence : **Navidrome**. Alternatives membres acceptées : Gonic, Airsonic-Advanced, Ampache… (hétérogénéité assumée).
- Apports décisifs d'OpenSubsonic : `musicBrainzId` sur morceaux/albums/artistes (pivot de réconciliation), `getOpenSubsonicExtensions` (découverte des capacités), `apiKeyAuthentication` (auth machine-à-machine).

## 2. Arbitrages tranchés

1. **Fédération v1 : index global pré-calculé** (scans périodiques, réconciliation par MBID, fallback heuristique titre/artiste/année). Mode hybride (index + fan-out à la requête) en v2.
2. **Pas d'ActivityPub** : le cluster est fermé, de petite taille, à confiance préétablie. ActivityPub (JSON-LD, inbox/outbox, signatures HTTP) résout des problèmes absents ici. Emprunts retenus : signature des requêtes inter-serveurs, sémantique de partage de bibliothèque à périmètre défini. Réévaluer pour une fédération ouverte inter-clusters.
3. **Protocole de fédération minimal** : l'API OpenSubsonic elle-même (REST/JSON sur HTTPS) + **manifeste de cluster signé** (membres, endpoints, capacités, mode de transport, contact) + endpoint `POST /notify` sur le Hub (refresh post-scan).
4. **Flux audio : relais par défaut en v1, redirection 302 signée réservée à J3** (révision de l'arbitrage tranchée le 2026-12-13, voir ADR 0003 et l'issue #58 SEC-N5) : une 302 vers un membre OpenSubsonic standard ne peut pas porter d'autorisation à durée courte sans y embarquer le credential du compte de service — un jeton perpétuel, interdit par les invariants §2/§3. Tant qu'aucun membre ne sait vérifier le jeton HMAC, le mode `direct` est refusé au chargement du manifeste et le flux passe par relais via le Hub. Jeton HMAC court (TTL minutes, scope contenu + utilisateur) prévu pour la 302 du futur. Membre derrière NAT → relais via le Hub. Fallback si l'instance cible tombe entre-temps (retry sur l'URL d'origine → logique du Hub).
5. **Topologie : contrats récursifs, déploiement profondeur 1.** Deux types de nœuds :
   - **Feuille** : serveur OpenSubsonic ordinaire.
   - **Agrégateur** : facade OpenSubsonic + manifeste de ses enfants ; peut être membre d'un autre agrégateur.
   - v1 : `allowNested: false`. Activation de la profondeur 2 uniquement sur cas d'usage réel de fédération de deux clusters, v1 rodée.

## 3. Invariants (posés dès la v1)

- **IDs composés avec provenance** : `hub.membre.idLocal` (extensible à des chaînes plus longues).
- **Manifeste acyclique**, profondeur bornée (~3 max).
- **Permissions réifiées par compte de service** à chaque niveau ; jamais de retransmission des credentials des utilisateurs finaux. Chaque membre reste maître du périmètre partagé.
- **Dégradation propre** selon les capacités annoncées par membre. Noyau garanti : API Subsonic 1.13+. Extensions optionnelles (lyrics, transcoding…) exposées par la facade seulement si couvertes.

## 4. Briques du Hub

1. **Facade OpenSubsonic** — endpoints agrégés (`search3`, `getArtists`, `getAlbum*`, `stream`, `getCoverArt`…), endpoints non fédérables servis localement ou renvoyés à un membre par défaut.
2. **Registre du cluster** — manifeste signé, capacités via `getOpenSubsonicExtensions`, santé via `ping`, mode de transport par membre (`direct` / `relay`).
3. **Gestionnaire d'identités** — mapping utilisateur Hub → comptes par membre (comptes de service).
4. **Index global** — `musicBrainzId → (membre, id local)` ; fallback heuristique avec score et statut "match faible".
5. **Moteur de requêtes** — v1 : index seul ; v2 : + fan-out court, merge, dédoublonnage.
6. **Routeur de flux** — 302 signée / relais, sélection d'instance (préférence configurable : coût réseau, fiabilité, transport direct), fallback multi-instances.

## 5. Schéma d'ensemble

```mermaid
flowchart LR
    subgraph Clients ["Clients Subsonic/OpenSubsonic"]
        C1["Mobile / desktop / web"]
    end
    subgraph Hub ["Agrégateur (récursif, profondeur 1 en v1)"]
        API["Facade OpenSubsonic"]
        REG["Registre + manifeste signé"]
        IDX["Index global (pivot MBID)"]
        FAN["Moteur de requêtes"]
        ROUTE["Routeur de flux<br/>302 signée / relais"]
    end
    subgraph Membres ["Membres (feuilles)"]
        M1["Navidrome"]
        M2["Airsonic-Adv."]
        M3["Gonic"]
    end
    C1 --> API --> ROUTE
    REG --> FAN
    IDX --> FAN
    API --> FAN --> M1 & M2 & M3
    ROUTE --> M1 & M2 & M3
    REG -. "getOpenSubsonicExtensions / ping" .-> M1 & M2 & M3
```

## 6. Points de vigilance

- **Juridique** : streamer la musique d'un tiers hors du cercle domestique sort de l'exception de copie privée (FR). Option défendable : catalogue partagé, lecture limitée à ses propres fichiers.
- **Versionnage Navidrome (0.x)** : choix SemVer (liberté de breaking changes), pas un signe d'immaturité. Ne pas figer la version ; ne pas coupler la surcouche à des détails d'implémentation hors spec.
- **Couverture hétérogène** : les serveurs membres n'implémentent pas tous les mêmes extensions ; toute fonctionnalité doit prévoir son mode dégradé.
