//! Brique 2 — Registre du cluster.
//!
//! Manifeste de cluster v1 chargé depuis un JSON versionné signé HMAC (membres,
//! endpoints, transport, contact — issue #5), capacités découvertes via
//! `getOpenSubsonicExtensions`, santé via `ping`.

pub mod health;
pub mod manifest;
pub mod member;
pub mod profile;
pub mod status;

use std::collections::HashMap;
use std::path::Path;

use tokio::sync::RwLock;

use crate::client::models::OpenSubsonicExtension;
use crate::domain::MemberId;
use crate::error::Result;
use crate::index::store::IndexStore;

use health::HealthMonitor;
use manifest::{ResolvedMember, SignedManifest};
use member::Member;

pub struct Registry {
    members: RwLock<HashMap<MemberId, Member>>,
    manifest: SignedManifest,
    /// Membres ajoutés à chaud, à la suite de ceux du manifeste chargé.
    added: std::sync::Mutex<Vec<MemberId>>,
    health: HealthMonitor,
    /// Tokens d'authentification `POST /notify` par membre (résolus depuis
    /// l'env au chargement, issue #8) — jamais loggués.
    notify_tokens: HashMap<MemberId, String>,
}

/// Comparaison de secrets en temps constant (longueur + XOR fold) :
/// invariant §3, un token ne doit pas fuiter par timing.
pub(crate) fn tokens_equal(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut acc = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        acc |= x ^ y;
    }
    acc == 0
}

impl Registry {
    /// Charge le manifeste signé depuis `manifest_path` (vérification HMAC +
    /// validation stricte, refus intégral si invalide), résout les credentials
    /// depuis l'environnement, construit le registre.
    pub fn load(
        manifest_path: &Path,
        secret: &[u8],
        request_timeout: std::time::Duration,
    ) -> Result<Self> {
        let signed = SignedManifest::load(manifest_path, secret)?;
        let resolved = signed.resolve_members()?;
        Self::from_resolved(signed, &resolved, request_timeout)
    }

    /// Construit le registre depuis un manifeste déjà chargé/vérifié et ses
    /// membres résolus (les deux issus du même `SignedManifest::load`).
    pub fn from_resolved(
        manifest: SignedManifest,
        resolved: &[ResolvedMember],
        request_timeout: std::time::Duration,
    ) -> Result<Self> {
        // Defense in depth : re-validation du schéma (load l'a déjà validé).
        manifest.manifest.validate()?;
        let members = resolved
            .iter()
            .map(|r| {
                (
                    MemberId(r.def.id.clone()),
                    Member::from_manifest(&r.def, &r.credential, request_timeout),
                )
            })
            .collect();
        let notify_tokens = resolved
            .iter()
            .filter_map(|r| {
                r.notify_token
                    .clone()
                    .map(|t| (MemberId(r.def.id.clone()), t))
            })
            .collect();
        Ok(Self {
            members: RwLock::new(members),
            manifest,
            added: Default::default(),
            health: HealthMonitor::new(),
            notify_tokens,
        })
    }

    /// Authentifie un `POST /notify?member=<id>&token=<…>` (issue #8, B4) :
    /// le membre doit être déclaré **et** présenter le token du manifeste
    /// (comparaison en temps constant, jamais loggué). Sans token déclaré
    /// pour ce membre → refus (pas de /notify ouvert).
    pub fn verify_notify(&self, member: &str, token: &str) -> bool {
        match self.notify_tokens.get(&MemberId(member.to_string())) {
            Some(expected) => tokens_equal(expected, token),
            None => false,
        }
    }

    pub async fn members(&self) -> Vec<Member> {
        self.members.read().await.values().cloned().collect()
    }

    /// Membres **disponibles** (`up` ou `degraded`, issue #7) : seuls
    /// destinataires des requêtes du Hub. Un membre `down` est esquivé.
    pub async fn available_members(&self) -> Vec<Member> {
        self.members
            .read()
            .await
            .values()
            .filter(|m| m.is_available())
            .cloned()
            .collect()
    }

    pub async fn get(&self, id: &MemberId) -> Option<Member> {
        self.members.read().await.get(id).cloned()
    }

    /// Active ou désactive un membre à chaud. Réactivé, il reste `down`
    /// jusqu'au prochain sondage.
    pub async fn set_disabled(&self, id: &MemberId, disabled: bool) {
        if let Some(m) = self.members.write().await.get_mut(id) {
            m.disabled = disabled;
            m.status = status::MemberStatus::Down;
        }
    }

    /// Ajoute un membre, ou remplace son accès, à chaud.
    pub async fn put(&self, member: Member) {
        if !self.manifest_order().contains(&member.id) {
            let mut added = self.added.lock().unwrap_or_else(|e| e.into_inner());
            added.push(member.id.clone());
        }
        self.members.write().await.insert(member.id.clone(), member);
    }

    /// Retire un membre du registre à chaud.
    pub async fn remove(&self, id: &MemberId) {
        self.members.write().await.remove(id);
    }

    /// Ordre de déclaration des membres dans le manifeste (dernier recours de
    /// la politique de sélection de source, issue #11 / C3).
    pub fn manifest_order(&self) -> Vec<MemberId> {
        let added = self.added.lock().unwrap_or_else(|e| e.into_inner());
        let declared = self.manifest.manifest.members.iter();
        declared
            .map(|m| MemberId(m.id.clone()))
            .chain(added.iter().cloned())
            .collect()
    }

    /// Capacités agrégées du cluster : union des extensions annoncées par les
    /// membres disponibles (`up`/`degraded`), versions fusionnées.
    pub async fn capabilities(&self) -> Vec<OpenSubsonicExtension> {
        use std::collections::BTreeMap;
        let members = self.members.read().await;
        let mut by_name: BTreeMap<String, Vec<i64>> = BTreeMap::new();
        for m in members.values().filter(|m| m.is_available()) {
            for ext in &m.capabilities {
                let versions = by_name.entry(ext.name.clone()).or_default();
                for v in &ext.versions {
                    if !versions.contains(v) {
                        versions.push(*v);
                    }
                }
            }
        }
        by_name
            .into_iter()
            .map(|(name, mut versions)| {
                versions.sort_unstable();
                OpenSubsonicExtension { name, versions }
            })
            .collect()
    }

    pub fn signed_manifest(&self) -> &SignedManifest {
        &self.manifest
    }

    /// Découverte des membres (`ping` + `getOpenSubsonicExtensions`, issue #6)
    /// : met à jour santé/capacités en mémoire **et persiste le profil de chaque
    /// membre en base** via `store` (table `member_profiles`, affichable avec
    /// `subnet members`). Les profils des membres retirés du registre sont
    /// supprimés (pas d'orphelin).
    pub async fn refresh_health(&self, store: &IndexStore) {
        let mut members = self.members.write().await;
        self.health.refresh(&mut members, store).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::models::OpenSubsonicExtension;
    use crate::registry::manifest::{Credential, ManifestBody, ManifestMember, SignedManifest};
    use crate::registry::member::Transport;
    use crate::registry::status::MemberStatus;

    const SECRET: &[u8] = &[0x42u8; 32];

    fn def(id: &str, url: &str) -> ManifestMember {
        ManifestMember {
            id: id.to_string(),
            url: url.to_string(),
            transport: Transport::Relay,
            service_user: "subnet".to_string(),
            contact: None,
            credential: crate::registry::manifest::CredentialRef::ApiKey {
                env: format!("SUBNET_TEST_{}_API_KEY", id.to_ascii_uppercase()),
            },
            notify: None,
        }
    }

    fn resolved(defs: &[ManifestMember]) -> Vec<ResolvedMember> {
        defs.iter()
            .map(|d| ResolvedMember {
                def: d.clone(),
                credential: Credential::ApiKey("k".to_string()),
                notify_token: None,
            })
            .collect()
    }

    fn body(defs: Vec<ManifestMember>) -> ManifestBody {
        ManifestBody {
            version: 1,
            cluster: "test".to_string(),
            allow_nested: false,
            members: defs,
        }
    }

    #[tokio::test]
    async fn from_resolved_construit_les_membres() {
        let defs = vec![
            def("a", "https://a.example.tld/"),
            def("b", "https://b.example.tld"),
        ];
        let signed = SignedManifest::sign(&body(defs.clone()), SECRET).unwrap();
        let reg =
            Registry::from_resolved(signed, &resolved(&defs), std::time::Duration::from_secs(1))
                .expect("from_resolved OK");

        let members = reg.members().await;
        assert_eq!(members.len(), 2);
        let a = reg.get(&MemberId("a".into())).await.expect("membre 'a'");
        assert_eq!(a.url, "https://a.example.tld", "trailing slash trimmée");
        assert_eq!(a.transport, Transport::Relay);
        assert_eq!(a.service_user, "subnet");
        assert_eq!(a.status, MemberStatus::Down, "non sondé = down par défaut");
        assert!(reg.available_members().await.is_empty());
        assert!(reg.get(&MemberId("inconnu".into())).await.is_none());
        // Le manifeste signé reste exposé tel quel.
        assert_eq!(reg.signed_manifest().manifest.members.len(), 2);
    }

    #[tokio::test]
    async fn from_resolved_rejette_un_manifeste_non_valide() {
        let mut b = body(vec![def("a", "https://a.example.tld")]);
        b.allow_nested = true; // interdit en v1
        let signed = SignedManifest::sign(&b, SECRET).unwrap();
        let err = Registry::from_resolved(
            signed,
            &resolved(&b.members),
            std::time::Duration::from_secs(1),
        )
        .err()
        .expect("allow_nested=true → rejet");
        assert!(err.to_string().contains("allow_nested"), "{err}");
    }

    #[tokio::test]
    async fn capabilities_agrege_union_des_extensions_des_membres_sains() {
        let defs = vec![
            def("a", "https://a.example.tld"),
            def("b", "https://b.example.tld"),
        ];
        let signed = SignedManifest::sign(&body(defs.clone()), SECRET).unwrap();
        let reg =
            Registry::from_resolved(signed, &resolved(&defs), std::time::Duration::from_secs(1))
                .unwrap();

        {
            let mut members = reg.members.write().await;
            let a = members.get_mut(&MemberId("a".into())).unwrap();
            a.status = MemberStatus::Up;
            a.capabilities = vec![
                OpenSubsonicExtension {
                    name: "lyrics".into(),
                    versions: vec![1, 3],
                },
                OpenSubsonicExtension {
                    name: "apiKeyAuthentication".into(),
                    versions: vec![1],
                },
            ];
            let b = members.get_mut(&MemberId("b".into())).unwrap();
            b.status = MemberStatus::Degraded;
            b.capabilities = vec![OpenSubsonicExtension {
                name: "lyrics".into(),
                versions: vec![2],
            }];
            // 'b' sain mais sans extensions ne doit pas empêcher 'a'.
        }

        let caps = reg.capabilities().await;
        let lyrics = caps.iter().find(|c| c.name == "lyrics").expect("lyrics");
        assert_eq!(lyrics.versions, vec![1, 2, 3], "union triée des versions");
        assert!(caps.iter().any(|c| c.name == "apiKeyAuthentication"));

        // Un membre down disparaît de l'agrégation.
        {
            let mut members = reg.members.write().await;
            members.get_mut(&MemberId("a".into())).unwrap().status = MemberStatus::Down;
        }
        let caps = reg.capabilities().await;
        let lyrics = caps.iter().find(|c| c.name == "lyrics").expect("lyrics");
        assert_eq!(lyrics.versions, vec![2], "seul le membre sain contribue");
        assert!(!caps.iter().any(|c| c.name == "apiKeyAuthentication"));
    }
}
