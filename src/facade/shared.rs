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
use crate::index::reconcile::normalize_text;

use super::home::Home;

/// Albums lus par contributeur (maximum de la spec).
const PER_CONTRIBUTOR: &str = "500";

/// Durée de vie d'un classement en mémoire.
const CACHE_TTL: Duration = Duration::from_secs(60);

/// Derniers classements calculés (`entry_key` dans l'ordre).
#[derive(Default)]
pub struct SharedListCache(Mutex<HashMap<SharedList, Ranking>>);

/// (date du calcul, `None` si périmé d'office ; clés dans l'ordre).
type Ranking = (Option<Instant>, Vec<String>);

impl SharedListCache {
    /// Classement connu et s'il est périmé. Le premier à le trouver périmé le
    /// rafraîchit : il repasse à neuf pour les suivants.
    fn get(&self, list: SharedList) -> Option<(Vec<String>, bool)> {
        let mut cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (at, keys) = cache.get_mut(&list)?;
        let stale = at.is_none_or(|at| at.elapsed() >= CACHE_TTL);
        if stale {
            *at = Some(Instant::now());
        }
        Some((keys.clone(), stale))
    }

    fn put(&self, list: SharedList, keys: Vec<String>) {
        let mut cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(list, (Some(Instant::now()), keys));
    }

    /// Périme tous les classements (tests).
    pub fn expire(&self) {
        let mut cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
        cache.values_mut().for_each(|(at, _)| *at = None);
    }
}

/// Recalcule et garde le classement.
async fn refresh(state: &AppState, list: SharedList) -> Result<Vec<String>> {
    let keys = ranking(state, list).await?;
    state.shared_lists.put(list, keys.clone());
    Ok(keys)
}

/// Une page de la liste commune `list`.
pub async fn album_list(
    state: &AppState,
    list: SharedList,
    offset: usize,
    size: usize,
) -> Result<Vec<IndexEntry>> {
    // Un classement périmé est servi tel quel et recalculé en tâche de fond :
    // seul le premier après un démarrage attend les membres.
    let keys = match state.shared_lists.get(list) {
        Some((keys, stale)) => {
            if stale {
                let state = state.clone();
                tokio::spawn(async move {
                    if let Err(e) = refresh(&state, list).await {
                        tracing::warn!(error = %e, "classement commun non rafraîchi");
                    }
                });
            }
            keys
        }
        None => refresh(state, list).await?,
    };
    let page: Vec<String> = keys.into_iter().skip(offset).take(size).collect();
    state.query.displayed(EntryKind::Album, &page).await
}

/// Albums lus chez un contributeur.
struct Contribution {
    member: MemberId,
    albums: Vec<Value>,
    /// Vue dossiers : les ids ne sont pas ceux de l'index.
    folders: bool,
}

/// Albums de la liste chez `home`. Un Subsonic refuse `highest` sur
/// `getAlbumList2` : repli sur `getAlbumList` (vue dossiers).
async fn read(home: Home, list: SharedList) -> Result<Contribution> {
    let params = [
        ("type".to_string(), list.list_type().as_str().to_string()),
        ("size".to_string(), PER_CONTRIBUTOR.to_string()),
    ];
    let (mut payload, key) = match home.call("getAlbumList2", &params).await {
        Ok(payload) => (payload, "albumList2"),
        Err(_) if list == SharedList::Highest => {
            (home.call("getAlbumList", &params).await?, "albumList")
        }
        Err(e) => return Err(e),
    };
    let albums = match payload[key]["album"].take() {
        Value::Array(albums) => albums,
        _ => Vec::new(),
    };
    Ok(Contribution {
        member: home.member().clone(),
        albums,
        folders: key == "albumList",
    })
}

/// Listes des contributeurs, lues en parallèle. Une bibliothèque `down` ou en
/// erreur est sautée.
async fn contributions(state: &AppState, list: SharedList) -> Vec<Contribution> {
    let mut calls = JoinSet::new();
    for user in &state.accounts().users {
        match Home::of(state, &HubUser(user.name.clone())).await {
            Ok(Some(home)) => {
                calls.spawn(read(home, list));
            }
            Ok(None) => {}
            Err(e) => tracing::warn!(user = %user.name, error = %e, "contributeur ignoré"),
        }
    }
    let mut out = Vec::new();
    while let Some(joined) = calls.join_next().await {
        match joined {
            Ok(Ok(contribution)) => out.push(contribution),
            Ok(Err(e)) => tracing::warn!(error = %e, "contributeur ignoré"),
            Err(e) => tracing::warn!(error = %e, "contributeur ignoré"),
        }
    }
    out
}

/// `(entry_key, valeur)` des albums d'un contributeur connus de l'index. En vue
/// dossiers, l'album est retrouvé par son titre et son artiste.
async fn keyed(
    state: &AppState,
    list: SharedList,
    from: &Contribution,
) -> Result<Vec<(String, i64)>> {
    let valued = from.albums.iter().filter_map(|a| {
        let value = match list {
            SharedList::Frequent => a["playCount"].as_i64().unwrap_or(1),
            SharedList::Highest => a["userRating"].as_i64()?,
        };
        Some((a, value))
    });
    let mut out = Vec::new();
    if from.folders {
        for (album, value) in valued {
            let text = |field: &str| album[field].as_str().map(normalize_text);
            let Some(title) = text("title").or_else(|| text("name")) else {
                continue;
            };
            let artist = text("artist").unwrap_or_default();
            let found = state
                .store
                .find_heuristic_candidates(EntryKind::Album, &title, &artist, 100)
                .await?;
            if let Some(entry) = found
                .into_iter()
                .filter(|e| e.member == from.member)
                .min_by(|a, b| a.local_id.0.cmp(&b.local_id.0))
            {
                out.push((entry.entry_key, value));
            }
        }
    } else {
        let ids: Vec<(LocalId, i64)> = valued
            .filter_map(|(a, value)| {
                let id: ComposedId = a["id"].as_str()?.parse().ok()?;
                Some((id.local, value))
            })
            .collect();
        let locals: Vec<LocalId> = ids.iter().map(|(id, _)| id.clone()).collect();
        let keys = state
            .store
            .entry_keys_of(&from.member, &locals, EntryKind::Album)
            .await?;
        out.extend(
            ids.iter()
                .filter_map(|(id, value)| Some((keys.get(id)?.clone(), *value))),
        );
    }
    Ok(out)
}

/// Classement des albums du cluster : écoutes additionnées (`frequent`), ou
/// moyenne des notes puis nombre de notes (`highest`) ; égalités par clé.
async fn ranking(state: &AppState, list: SharedList) -> Result<Vec<String>> {
    // `entry_key` → (total, nombre de contributeurs).
    let mut totals: HashMap<String, (i64, i64)> = HashMap::new();
    for contribution in contributions(state, list).await {
        // Deux exemplaires d'un album dans une même bibliothèque ne comptent
        // que pour un contributeur.
        let mut mine: HashMap<String, i64> = HashMap::new();
        for (key, value) in keyed(state, list, &contribution).await? {
            let total = mine.entry(key).or_insert(0);
            *total = match list {
                SharedList::Frequent => *total + value,
                SharedList::Highest => (*total).max(value),
            };
        }
        for (key, value) in mine {
            let total = totals.entry(key).or_default();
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
