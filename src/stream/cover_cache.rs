//! Pochettes gardées en mémoire : chacune ne coûte qu'un aller-retour (et un
//! redimensionnement) au membre, quel que soit le nombre de clients.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::Bytes;

/// Taille totale gardée ; les plus anciennes sortent d'abord.
const CAPACITY: usize = 32 * 1024 * 1024;

/// Au-delà, une image n'est pas gardée.
const MAX_IMAGE: usize = 2 * 1024 * 1024;

/// Une pochette changée chez le membre réapparaît au bout de ce délai.
const TTL: Duration = Duration::from_secs(24 * 3600);

/// (id composé, taille demandée).
pub type CoverKey = (String, Option<u32>);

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
}
