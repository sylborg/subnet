//! Pochettes gardées en mémoire : chacune ne coûte qu'un aller-retour (et un
//! redimensionnement) au membre, quel que soit le nombre de clients.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use sha2::{Digest, Sha256};

/// Taille totale gardée ; les plus anciennes sortent d'abord.
const CAPACITY: usize = 32 * 1024 * 1024;

/// Au-delà, une image n'est pas gardée.
const MAX_IMAGE: usize = 2 * 1024 * 1024;

/// Une pochette changée chez le membre réapparaît au bout de ce délai.
const TTL: Duration = Duration::from_secs(24 * 3600);

/// Des octets identiques servis pour autant d'albums distincts d'un même
/// membre sont son image par défaut (albums sans pochette), pas une pochette.
/// Trois et non deux : un coffret dont les disques partagent la même vraie
/// pochette ne doit pas être pris pour un placeholder.
const PLACEHOLDER_MIN_ALBUMS: usize = 3;

/// Borne de la mémoire des empreintes vues (remise à zéro au-delà).
const SEEN_MAX: usize = 10_000;

/// (id composé, taille demandée).
pub type CoverKey = (String, Option<u32>);

/// (membre, taille demandée, SHA-256 de l'image).
type Fingerprint = (String, Option<u32>, [u8; 32]);

#[derive(Clone)]
pub struct Cover {
    pub content_type: String,
    pub bytes: Bytes,
}

#[derive(Default)]
struct Inner {
    covers: HashMap<CoverKey, (Instant, Cover)>,
    order: VecDeque<CoverKey>,
    size: usize,
    seen: HashMap<Fingerprint, Vec<(CoverKey, Option<String>)>>,
    placeholders: HashSet<Fingerprint>,
}

#[derive(Default)]
pub struct CoverCache(Mutex<Inner>);

impl CoverCache {
    pub fn get(&self, key: &CoverKey) -> Option<Cover> {
        let inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .covers
            .get(key)
            .filter(|(at, _)| at.elapsed() < TTL)
            .map(|(_, cover)| cover.clone())
    }

    /// Vrai si `bytes` est l'image par défaut de `member` : les pochettes déjà
    /// gardées avec ces octets sont alors retirées, et le cas est retenu.
    /// Détection par contenu : la spec OpenSubsonic n'a aucun signal pour
    /// « pas de pochette », et les serveurs répondent 200 avec leur placeholder.
    /// `voter` : l'album que représente `key`. Un même album a plusieurs ids de
    /// pochette chez Subsonic (album, dossier) : il ne compte qu'une fois.
    pub fn is_placeholder(
        &self,
        key: &CoverKey,
        member: &str,
        voter: Option<&str>,
        bytes: &[u8],
    ) -> bool {
        let fp: Fingerprint = (member.to_string(), key.1, Sha256::digest(bytes).into());
        let mut inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if inner.placeholders.contains(&fp) {
            return true;
        }
        if inner.seen.len() >= SEEN_MAX {
            inner.seen.clear();
        }
        let seen = inner.seen.entry(fp.clone()).or_default();
        if !seen.iter().any(|(k, _)| k == key) {
            seen.push((key.clone(), voter.map(str::to_string)));
        }
        let albums: HashSet<&String> = seen.iter().filter_map(|(_, v)| v.as_ref()).collect();
        if albums.len() < PLACEHOLDER_MIN_ALBUMS {
            return false;
        }
        let keys: Vec<CoverKey> = inner
            .seen
            .remove(&fp)
            .unwrap_or_default()
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        for k in &keys {
            if let Some((_, old)) = inner.covers.remove(k) {
                inner.size -= old.bytes.len();
            }
        }
        inner.order.retain(|k| !keys.contains(k));
        inner.placeholders.insert(fp);
        true
    }

    pub fn put(&self, key: CoverKey, cover: Cover) {
        if cover.bytes.len() > MAX_IMAGE {
            return;
        }
        let mut inner = self.0.lock().unwrap_or_else(|e| e.into_inner());
        inner.size += cover.bytes.len();
        match inner.covers.insert(key.clone(), (Instant::now(), cover)) {
            Some((_, old)) => inner.size -= old.bytes.len(),
            None => inner.order.push_back(key),
        }
        while inner.size > CAPACITY {
            let Some(oldest) = inner.order.pop_front() else {
                break;
            };
            if let Some((_, old)) = inner.covers.remove(&oldest) {
                inner.size -= old.bytes.len();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cover(len: usize) -> Cover {
        Cover {
            content_type: "image/png".into(),
            bytes: Bytes::from(vec![0; len]),
        }
    }

    #[test]
    fn la_capacite_evince_les_plus_anciennes() {
        let cache = CoverCache::default();
        let key = |n: usize| (format!("m.al-{n}"), None);
        let count = CAPACITY / MAX_IMAGE;
        for n in 0..=count {
            cache.put(key(n), cover(MAX_IMAGE));
        }
        assert!(cache.get(&key(0)).is_none(), "la plus ancienne sort");
        assert!(cache.get(&key(count)).is_some());
        cache.put(key(99), cover(MAX_IMAGE + 1));
        assert!(cache.get(&key(99)).is_none(), "image trop grosse");
    }

    /// Chaque clé représente son propre album.
    fn detect(cache: &CoverCache, key: CoverKey, member: &str, img: &[u8]) -> bool {
        cache.is_placeholder(&key, member, Some(&key.0), img)
    }

    fn placeholder_key(n: usize) -> CoverKey {
        (format!("nd.al-{n}"), None)
    }

    #[test]
    fn des_octets_identiques_pour_trois_albums_sont_une_image_par_defaut() {
        let cache = CoverCache::default();
        let img = [7u8; 64];
        assert!(!detect(&cache, placeholder_key(1), "nd", &img));
        assert!(!detect(&cache, placeholder_key(2), "nd", &img));
        assert!(detect(&cache, placeholder_key(3), "nd", &img));
        assert!(
            detect(&cache, placeholder_key(4), "nd", &img),
            "retenu pour les albums suivants"
        );
    }

    #[test]
    fn deux_disques_partageant_une_pochette_ne_sont_pas_un_placeholder() {
        let cache = CoverCache::default();
        let img = [7u8; 64];
        assert!(!detect(&cache, placeholder_key(1), "nd", &img));
        assert!(!detect(&cache, placeholder_key(2), "nd", &img));
        assert!(
            !detect(&cache, placeholder_key(2), "nd", &img),
            "le même album relu ne compte pas deux fois"
        );
    }

    #[test]
    fn des_pochettes_differentes_ne_sont_jamais_un_placeholder() {
        let cache = CoverCache::default();
        for n in 0..10 {
            assert!(!detect(&cache, placeholder_key(n), "nd", &[n as u8; 64]));
        }
    }

    #[test]
    fn l_image_par_defaut_d_un_membre_ne_touche_pas_les_autres_membres() {
        let cache = CoverCache::default();
        let img = [7u8; 64];
        for n in 1..=3 {
            detect(&cache, placeholder_key(n), "nd", &img);
        }
        assert!(!detect(&cache, ("sub.al-1".into(), None), "sub", &img));
    }

    #[test]
    fn la_detection_retire_les_pochettes_deja_gardees() {
        let cache = CoverCache::default();
        let img = [7u8; 64];
        for n in 1..=3 {
            cache.put(placeholder_key(n), cover(64));
            detect(&cache, placeholder_key(n), "nd", &img);
        }
        assert!(cache.get(&placeholder_key(1)).is_none());
    }

    #[test]
    fn les_pochettes_d_un_meme_album_ne_comptent_qu_une_fois() {
        let cache = CoverCache::default();
        let img = [7u8; 64];
        for n in 1..=3 {
            assert!(!cache.is_placeholder(&placeholder_key(n), "nd", Some("album"), &img));
        }
        assert!(!cache.is_placeholder(&placeholder_key(4), "nd", None, &img));
    }
}
