//! Listes d'albums **communes** (ADR 0008) : « mieux notés » et « fréquemment
//! joués » agrégés à la lecture sur les bibliothèques de rattachement des
//! utilisateurs du Hub, avec leurs comptes délégués. Rien n'est stocké, et la
//! réponse est servie depuis l'index : aucun champ propre à un utilisateur.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::task::JoinSet;

use crate::app::AppState;
use crate::config::SharedList;
use crate::domain::{ComposedId, LocalId, MemberId};
use crate::error::Result;
use crate::identity::HubUser;
use crate::index::model::{EntryKind, IndexEntry};

use super::home::Home;

/// Albums lus par contributeur (maximum de la spec).
const PER_CONTRIBUTOR: &str = "500";

/// Durée de vie d'un classement en mémoire.
const CACHE_TTL: Duration = Duration::from_secs(60);

/// Derniers classements calculés (`entry_key` dans l'ordre).
#[derive(Default)]
pub struct SharedListCache(Mutex<HashMap<SharedList, (Instant, Vec<String>)>>);

impl SharedListCache {
    fn get(&self, list: SharedList) -> Option<Vec<String>> {
        let cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
        cache
            .get(&list)
            .filter(|(at, _)| at.elapsed() < CACHE_TTL)
            .map(|(_, keys)| keys.clone())
    }

    fn put(&self, list: SharedList, keys: Vec<String>) {
        let mut cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(list, (Instant::now(), keys));
    }
}

/// Une page de la liste commune `list`.
pub async fn album_list(
    state: &AppState,
    list: SharedList,
    offset: usize,
    size: usize,
) -> Result<Vec<IndexEntry>> {
    let keys = match state.shared_lists.get(list) {
        Some(keys) => keys,
        None => {
            let keys = ranking(state, list).await?;
            state.shared_lists.put(list, keys.clone());
            keys
        }
    };
    let page: Vec<String> = keys.into_iter().skip(offset).take(size).collect();
    state.query.displayed(EntryKind::Album, &page).await
}

/// Albums de chaque contributeur, lus en parallèle. Une bibliothèque `down`
/// ou en erreur est sautée.
async fn contributions(state: &AppState, list: SharedList) -> Vec<(MemberId, Value)> {
    let params = [
        ("type".to_string(), list.list_type().as_str().to_string()),
        ("size".to_string(), PER_CONTRIBUTOR.to_string()),
    ];
    let mut calls = JoinSet::new();
    for user in &state.config.users {
        let home = match Home::of(state, &HubUser(user.name.clone())).await {
            Ok(Some(home)) => home,
            Ok(None) => continue,
            Err(e) => {
                tracing::warn!(user = %user.name, error = %e, "contributeur ignoré");
                continue;
            }
        };
        let params = params.clone();
        calls.spawn(async move {
            let payload = home.call("getAlbumList2", &params).await;
            (home.member().clone(), payload)
        });
    }
    let mut out = Vec::new();
    while let Some(joined) = calls.join_next().await {
        match joined {
            Ok((member, Ok(payload))) => out.push((member, payload)),
            Ok((member, Err(e))) => {
                tracing::warn!(member = %member, error = %e, "contributeur ignoré")
            }
            Err(e) => tracing::warn!(error = %e, "contributeur ignoré"),
        }
    }
    out
}

/// Classement des albums du cluster : écoutes additionnées (`frequent`), ou
/// moyenne des notes puis nombre de notes (`highest`) ; égalités par clé.
async fn ranking(state: &AppState, list: SharedList) -> Result<Vec<String>> {
    // `entry_key` → (total, nombre de contributeurs).
    let mut totals: HashMap<String, (i64, i64)> = HashMap::new();
    for (member, payload) in contributions(state, list).await {
        let albums: Vec<(LocalId, i64)> = payload["albumList2"]["album"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| {
                let id: ComposedId = a["id"].as_str()?.parse().ok()?;
                let value = match list {
                    SharedList::Frequent => a["playCount"].as_i64().unwrap_or(1),
                    SharedList::Highest => a["userRating"].as_i64()?,
                };
                Some((id.local, value))
            })
            .collect();
        let ids: Vec<LocalId> = albums.iter().map(|(id, _)| id.clone()).collect();
        let keys = state
            .store
            .entry_keys_of(&member, &ids, EntryKind::Album)
            .await?;
        // Deux exemplaires d'un album dans une même bibliothèque ne comptent
        // que pour un contributeur.
        let mut mine: HashMap<&String, i64> = HashMap::new();
        for (id, value) in &albums {
            let Some(key) = keys.get(id) else {
                continue;
            };
            let total = mine.entry(key).or_insert(0);
            *total = match list {
                SharedList::Frequent => *total + value,
                SharedList::Highest => (*total).max(*value),
            };
        }
        for (key, value) in mine {
            let total = totals.entry(key.clone()).or_default();
            total.0 += value;
            total.1 += 1;
        }
    }
    let mut ranked: Vec<(String, (i64, i64))> = totals.into_iter().collect();
    ranked.sort_by(|(ka, a), (kb, b)| {
        let order = match list {
            SharedList::Frequent => b.0.cmp(&a.0),
            // Moyennes comparées sans flottants : b.total/b.n et a.total/a.n.
            SharedList::Highest => (b.0 * a.1).cmp(&(a.0 * b.1)).then(b.1.cmp(&a.1)),
        };
        order.then_with(|| ka.cmp(kb))
    });
    Ok(ranked.into_iter().map(|(key, _)| key).collect())
}
