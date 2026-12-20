//! Rapatriement d'un album d'un membre vers le dossier musical de sa propre
//! bibliothèque (ADR 0008) : un aperçu ([`plan`]), puis la copie ([`apply`]).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::AsyncWriteExt;

use crate::app::AppState;
use crate::client::models::Child;
use crate::client::OpenSubsonicClient;
use crate::domain::{ComposedId, LocalId, MemberId};
use crate::error::{Error, Result};
use crate::index::model::EntryKind;
use crate::registry::member::Member;

/// Un fichier entier (FLAC, liaison lente) peut dépasser de loin le délai des
/// requêtes ordinaires.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(3600);
const ATTEMPTS: usize = 4;
/// Octets par nom de fichier ou de dossier (limite usuelle : 255, suffixes compris).
const NAME_BYTES: usize = 180;
const PART_SUFFIX: &str = ".rapatriement";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Copy,
    /// Le même contenu est déjà dans la bibliothèque de destination.
    Owned(ComposedId),
    /// Le fichier visé existe déjà, à la taille annoncée.
    Present,
}

#[derive(Debug)]
pub struct Item {
    pub id: ComposedId,
    pub title: String,
    /// Chemin relatif au dossier de destination.
    pub path: PathBuf,
    pub size: Option<u64>,
    pub action: Action,
}

#[derive(Debug)]
pub struct Plan {
    pub dest: PathBuf,
    pub items: Vec<Item>,
}

/// Aperçu : rien n'est écrit. La liste des morceaux est lue chez le membre
/// source ; ce que `home` possède déjà est lu dans l'index.
pub async fn plan(
    state: &AppState,
    album: &ComposedId,
    home: &MemberId,
    dest: &Path,
) -> Result<Plan> {
    if album.member == *home {
        return Err(Error::BadRequest(
            "l'album est déjà sur le membre de destination".into(),
        ));
    }
    member(state, home).await?;
    if state.store.count_member(home).await? == 0 {
        return Err(Error::BadRequest(format!(
            "'{home}' n'est pas indexé : lancer `subnet rescan {home}`"
        )));
    }
    let detail = member(state, &album.member)
        .await?
        .client()
        .get_album(&album.local.0)
        .await?;
    let artist = detail.album.artist.as_deref().unwrap_or("Artiste inconnu");
    let discs: HashSet<i64> = detail
        .song
        .iter()
        .map(|s| s.disc_number.unwrap_or(1))
        .collect();

    let mut taken = HashSet::new();
    let mut items = Vec::new();
    for song in &detail.song {
        let id = ComposedId::new(album.member.clone(), LocalId(song.id.clone()));
        let size = song.size.and_then(|s| u64::try_from(s).ok());
        let wanted = relative_path(artist, &detail.album.name, song, discs.len() > 1);
        let owned = state
            .query
            .occurrences_of(&id, EntryKind::Track)
            .await
            .map_err(|_| {
                Error::BadRequest(format!(
                    "morceau {id} absent de l'index : lancer `subnet rescan {}`",
                    album.member
                ))
            })?
            .into_iter()
            .find(|e| e.member == *home);
        let (path, action) = match owned {
            Some(copy) => (wanted, Action::Owned(copy.composed_id())),
            None => free_path(dest, wanted, size, &mut taken),
        };
        items.push(Item {
            id,
            title: song.title.clone(),
            path,
            size,
            action,
        });
    }
    Ok(Plan {
        dest: dest.to_path_buf(),
        items,
    })
}

/// Copie les fichiers du plan, et retourne leur nombre. Le premier échec
/// arrête la copie ; les fichiers déjà complets restent, et relancer les saute.
pub async fn apply(state: &AppState, plan: &Plan) -> Result<usize> {
    // Jamais créé : un partage non monté ne doit pas être rempli à côté.
    if !plan.dest.is_dir() {
        return Err(Error::BadRequest(format!(
            "dossier de destination introuvable : {}",
            plan.dest.display()
        )));
    }
    let mut copied = 0;
    for item in plan.items.iter().filter(|i| i.action == Action::Copy) {
        let client = member(state, &item.id.member)
            .await?
            .client_with_timeout(DOWNLOAD_TIMEOUT);
        copy(&client, item, &plan.dest).await?;
        copied += 1;
    }
    Ok(copied)
}

async fn member(state: &AppState, id: &MemberId) -> Result<Member> {
    state
        .registry
        .get(id)
        .await
        .ok_or_else(|| Error::UnknownMember(id.to_string()))
}

/// Écrit sous un nom temporaire, renommé une fois le fichier entier.
async fn copy(client: &OpenSubsonicClient, item: &Item, dest: &Path) -> Result<()> {
    let target = dest.join(&item.path);
    let mut part = target.clone().into_os_string();
    part.push(PART_SUFFIX);
    let part = PathBuf::from(part);
    let parent = target.parent().unwrap_or(dest);
    let created: Vec<PathBuf> = parent
        .ancestors()
        .take_while(|d| *d != dest && !d.exists())
        .map(Path::to_path_buf)
        .collect();

    let result = async {
        tokio::fs::create_dir_all(parent).await?;
        download(client, item, &part).await?;
        if target.exists() {
            return Err(Error::BadRequest(format!(
                "{} est apparu entre-temps : rien n'est écrasé",
                target.display()
            )));
        }
        tokio::fs::rename(&part, &target).await?;
        Ok(())
    }
    .await;

    if result.is_err() {
        // Nettoyage au mieux : l'erreur d'origine prime.
        let _ = tokio::fs::remove_file(&part).await;
        for dir in created {
            let _ = tokio::fs::remove_dir(dir).await;
        }
    }
    result
}

/// Quelques essais, en reprenant là où le précédent s'est arrêté si le membre
/// accepte `Range`. La taille reçue doit être la taille annoncée.
async fn download(client: &OpenSubsonicClient, item: &Item, part: &Path) -> Result<()> {
    // Un reste d'une exécution interrompue n'est pas repris.
    let mut file = tokio::fs::File::create(part).await?;
    let mut written: u64 = 0;
    let mut last = None;
    for _ in 0..ATTEMPTS {
        let range = (written > 0).then(|| format!("bytes={written}-"));
        let mut response = match client.download(&item.id.local.0, range.as_deref()).await {
            Ok(r) => r,
            Err(e) => {
                last = Some(Error::from(e));
                continue;
            }
        };
        let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT
            && response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.starts_with(&format!("bytes {written}-")));
        if !resumed {
            file = tokio::fs::File::create(part).await?;
            written = 0;
        }
        loop {
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    file.write_all(&chunk).await?;
                    written += chunk.len() as u64;
                }
                Ok(None) => match item.size {
                    Some(size) if written != size => {
                        last = Some(Error::BadRequest(format!(
                            "{} : {written} octets reçus sur {size}",
                            item.id
                        )));
                        // Trop long : ce n'est pas le bon contenu, on repart.
                        if written > size {
                            written = 0;
                        }
                        break;
                    }
                    _ => {
                        file.sync_all().await?;
                        return Ok(());
                    }
                },
                Err(e) => {
                    last = Some(e.into());
                    break;
                }
            }
        }
        file.flush().await?;
    }
    Err(last.unwrap_or_else(|| Error::BadRequest(format!("{} : transfert impossible", item.id))))
}

/// Rangement : `artiste/album/[disque-]piste - titre.ext`.
fn relative_path(artist: &str, album: &str, song: &Child, several_discs: bool) -> PathBuf {
    let ext = song
        .suffix
        .as_deref()
        .filter(|s| (1..=5).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "bin".into());
    let number = match song.track {
        Some(track) if several_discs => {
            format!("{}-{track:02} - ", song.disc_number.unwrap_or(1))
        }
        Some(track) => format!("{track:02} - "),
        None => String::new(),
    };
    let file = safe_name(&format!("{number}{}", song.title));
    [safe_name(artist), safe_name(album), format!("{file}.{ext}")]
        .iter()
        .collect()
}

/// Un nom venu d'un autre serveur, réduit à **un seul** composant de chemin,
/// accepté aussi par un partage SMB.
fn safe_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let mut name = cleaned
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string();
    while name.len() > NAME_BYTES {
        name.pop();
    }
    if name.is_empty() {
        "_".into()
    } else {
        name
    }
}

/// Le chemin voulu, ou `nom (2).ext`… s'il est pris par un autre fichier.
fn free_path(
    dest: &Path,
    wanted: PathBuf,
    size: Option<u64>,
    taken: &mut HashSet<PathBuf>,
) -> (PathBuf, Action) {
    let stem = wanted.file_stem().unwrap_or_default().to_string_lossy();
    let ext = wanted.extension().unwrap_or_default().to_string_lossy();
    let mut candidate = wanted.clone();
    let mut n = 1;
    loop {
        if !taken.contains(&candidate) {
            match std::fs::metadata(dest.join(&candidate)) {
                Err(_) => {
                    taken.insert(candidate.clone());
                    return (candidate, Action::Copy);
                }
                Ok(m) if Some(m.len()) == size => {
                    taken.insert(candidate.clone());
                    return (candidate, Action::Present);
                }
                Ok(_) => {}
            }
        }
        n += 1;
        candidate = wanted.with_file_name(format!("{stem} ({n}).{ext}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn un_nom_distant_ne_sort_jamais_de_son_dossier() {
        for raw in ["../../etc", "a/b", "..", "  ", "c:\\x"] {
            let name = safe_name(raw);
            assert_eq!(Path::new(&name).components().count(), 1, "{raw} → {name}");
            assert_ne!(name, "..", "{raw}");
        }
        assert!(safe_name(&"é".repeat(300)).len() <= NAME_BYTES);
    }
}
