# Subnet

**Surcouche de fédération pour serveurs Subsonic/OpenSubsonic** : Subnet agrège plusieurs bibliothèques musicales auto-hébergées (ex. Navidrome, Gonic, Airsonic-Advanced) en un **cluster familial ou amical**, exposé comme une **unique API OpenSubsonic**. Tous les clients Subsonic existants (Symfonium, Feishin, Ultrasonic, DSub…) s'y connectent sans modification.

> Nom : **Sub**sonic + **net**work, un sous-réseau de serveurs de streaming.

## Principe

- Les membres du cluster sont des serveurs **OpenSubsonic** ordinaires ; Subnet est à la fois un **client OpenSubsonic** vers chaque membre et un **serveur OpenSubsonic** pour les applications finales.
- Un **index global pré-calculé**, réconcilié par `musicBrainzId`, unifie les catalogues.
- Un **manifeste de cluster signé** déclare les membres, leurs capacités (découvertes via `getOpenSubsonicExtensions`) et leur joignabilité.
- Le **flux audio** passe par redirection 302 signée (membre joignable) ou par relais (membre derrière NAT), décidé dynamiquement.
- Les **permissions sont réifiérées** : chaque membre expose un compte de service au périmètre réduit et reste maître de ce qu'il partage.

```mermaid
flowchart LR
    C["Clients Subsonic/OpenSubsonic"] --> API
    subgraph Hub ["Subnet (agrégateur)"]
        API["Facade OpenSubsonic"]
        REG["Registre + manifeste signé"]
        IDX["Index global (pivot MBID)"]
        FAN["Moteur de requêtes"]
        ROUTE["Routeur de flux (302 signée / relais)"]
    end
    subgraph M ["Membres"]
        M1["Navidrome"]
        M2["Gonic"]
        M3["Airsonic-Adv."]
    end
    REG --> FAN
    IDX --> FAN
    API --> FAN --> M1 & M2 & M3
    API --> ROUTE --> M1 & M2 & M3
    REG -. "ping / capacités" .-> M1 & M2 & M3
```

## État

Projet en phase de démarrage (v1, profondeur 1 : un agrégateur, des feuilles). Découpage agile par features et jalons dans les [issues](../../issues).

| Jalon | Objectif |
|---|---|
| J1 | Index global construit et consultable (2 membres, réconciliation MBID) |
| J2 | Un client standard se connecte, navigue et cherche sur tout le cluster |
| J3 | Streaming de bout en bout (302 signée + relais) |
| J4 | Exploitation complète : santé, notify, CLI, packaging |

## Choix d'architecture (résumé)

- **Surcouche, pas de fork** : aucun serveur membre n'est modifié.
- **Pas d'ActivityPub** en v1 : cluster fermé à confiance préétablie ; l'API OpenSubsonic + manifeste suffisent.
- **Contrats récursifs, profondeur 1** : IDs composés avec provenance, manifeste acyclique, profondeur bornée — l'imbrication (`allowNested`) reste désactivée jusqu'à un cas d'usage réel de fédération inter-clusters.

Détails : [ARCHITECTURE.md](docs/ai/architecture.md).

## Avertissement

Subnet cible un usage **privé** (cercle familial/amical). Le partage de fichiers entre tiers sort du cadre de l'exception de copie privée ; chaque opérateur reste responsable du périmètre de partage de son instance.

