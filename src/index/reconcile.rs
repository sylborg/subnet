//! Réconciliation des occurrences d'un même contenu entre membres — issue #10
//! ([C2] Réconciliation MBID), ADR 0002 option 2.
//!
//! Toute entrée de l'index porte une **clé de regroupement** (`entry_key`,
//! interne, jamais exposée dans l'API — ADR 0002) :
//!
//! - `mbid:<uuid>` si l'occurrence a un `musicBrainzId` : pivot prioritaire,
//!   statut [`MatchStatus::ExactMbid`], pas de score ;
//! - `heur:<titre_norm>|<artiste_norm>|<année>` sinon : fallback heuristique
//!   sur titre/artiste/année **normalisés** (casse, accents, ponctuation
//!   gommés), mode dégradé tracé comme tel (invariant §5).
//!
//! Le **score** (dans [0, 1]) mesure la similarité du match heuristique contre
//! les occurrences déjà indexées de même titre/artiste normalisés : pondéré
//! titre 0.5 / artiste 0.3 / année 0.2 (les trois champs de l'heuristique de
//! l'issue). Sous [`WEAK_MATCH_THRESHOLD`], le match est marqué
//! [`MatchStatus::WeakMatch`] « à confirmer » ; le score reste tracé.
//!
//! **Aucune fusion destructive** (critère C2) : chaque occurrence garde sa
//! ligne et sa clé primaire `(member, local_id)` ; un groupe de réconciliation
//! n'est qu'une vue de lecture (`GROUP BY entry_key`), et la provenance reste
//! requêtable occurrence par occurrence ([`crate::index::store::IndexStore::find_by_composed`],
//! [`crate::index::store::IndexStore::find_by_entry_key`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;

use crate::domain::MusicBrainzId;

use super::model::{EntryKind, IndexEntry, MatchStatus};

/// Seuil du score heuristique : en dessous, le match est « faible »
/// ([`MatchStatus::WeakMatch`], à confirmer). Avec titre et artiste égaux
/// (dice = 1.0), le score vaut `0.8 + 0.2 * score_année` : années égales → 1.0,
/// année manquante d'un côté → 0.9 (match), années différentes → 0.8 (faible).
pub const WEAK_MATCH_THRESHOLD: f64 = 0.85;

/// Pondérations de l'heuristique titre/artiste/année (issue #10).
const W_TITLE: f64 = 0.5;
const W_ARTIST: f64 = 0.3;
const W_YEAR: f64 = 0.2;

/// Retire les diacritiques des caractères latins usuels (Latin-1 Supplement
/// et Latin Extended-A) : suffisant pour un cluster familial (FR), sans
/// dépendance externe (Cargo.lock gelé hors `cargo update` justifié).
fn deaccent(c: char) -> char {
    let base = match c {
        'À'..='Å' | 'Æ' => 'A',
        'Ç' => 'C',
        'È'..='Ë' => 'E',
        'Ì'..='Ï' => 'I',
        'Ð' => 'D',
        'Ñ' => 'N',
        'Ò'..='Ö' | 'Ø' => 'O',
        'Ù'..='Ü' => 'U',
        'Ý' => 'Y',
        'Þ' => 'T',
        'ß' => 's',
        'à'..='å' | 'æ' => 'a',
        'ç' => 'c',
        'è'..='ë' => 'e',
        'ì'..='ï' => 'i',
        'ð' => 'd',
        'ñ' => 'n',
        'ò'..='ö' | 'ø' => 'o',
        'ù'..='ü' => 'u',
        'ý' | 'ÿ' => 'y',
        'þ' => 't',
        // Latin Extended-A (selected)
        'Ā'..='ā' => 'a',
        'Ă'..='ă' => 'a',
        'Ą'..='ą' => 'a',
        'Ć'..='ć' => 'c',
        'Ĉ'..='ĉ' => 'c',
        'Ċ'..='ċ' => 'c',
        'Č'..='č' => 'c',
        'Ď'..='ď' => 'd',
        'Đ'..='đ' => 'd',
        'Ē'..='ē' => 'e',
        'Ĕ'..='ĕ' => 'e',
        'Ė'..='ė' => 'e',
        'Ę'..='ę' => 'e',
        'Ě'..='ě' => 'e',
        'Ĝ'..='ĝ' => 'g',
        'Ğ'..='ğ' => 'g',
        'Ġ'..='ġ' => 'g',
        'Ģ'..='ģ' => 'g',
        'Ĥ'..='ĥ' => 'h',
        'Ħ'..='ħ' => 'h',
        'Ĩ'..='ĩ' => 'i',
        'Ī'..='ī' => 'i',
        'Ĳ' | 'ĳ' => 'i',
        'Ĭ'..='ĭ' => 'i',
        'Į'..='į' => 'i',
        'İ' => 'i',
        'ı' => 'i',
        'Ĵ'..='ĵ' => 'j',
        'Ķ'..='ķ' => 'k',
        'ĸ' => 'k',
        'Ĺ'..='ĺ' => 'l',
        'Ļ'..='ļ' => 'l',
        'Ľ'..='ľ' => 'l',
        'Ŀ'..='ŀ' => 'l',
        'Ł'..='ł' => 'l',
        'Ń'..='ń' => 'n',
        'Ņ'..='ņ' => 'n',
        'Ň'..='ň' => 'n',
        'ŉ' => 'n',
        'Ŋ'..='ŋ' => 'n',
        'Ō'..='ō' => 'o',
        'Ŏ'..='ŏ' => 'o',
        'Ő'..='ő' => 'o',
        'Œ' | 'œ' => 'o',
        'Ŕ'..='ŕ' => 'r',
        'Ŗ'..='ŗ' => 'r',
        'Ř'..='ř' => 'r',
        'Ś'..='ś' => 's',
        'Ŝ'..='ŝ' => 's',
        'Ş'..='ş' => 's',
        'Š'..='š' => 's',
        'Ţ'..='ţ' => 't',
        'Ť'..='ť' => 't',
        'Ŧ'..='ŧ' => 't',
        'Ũ'..='ũ' => 'u',
        'Ū'..='ū' => 'u',
        'Ŭ'..='ŭ' => 'u',
        'Ů'..='ů' => 'u',
        'Ű'..='ű' => 'u',
        'Ų'..='ų' => 'u',
        'Ŵ'..='ŵ' => 'w',
        'Ŷ'..='ŷ' => 'y',
        'Ÿ' => 'y',
        'Ź'..='ź' => 'z',
        'Ż'..='ż' => 'z',
        'Ž'..='ž' => 'z',
        'ſ' => 's',
        other => other,
    };
    base.to_lowercase().next().unwrap_or(c)
}

/// Normalise un texte pour la réconciliation : minuscules, sans accents, tout
/// caractère non alphanumérique ramené à un espace, espaces collapsés.
/// « Héllo, Wörld! » et «hello world» ont la même forme normalisée.
pub fn normalize_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut last_space = true; // collapse les espaces (et le trim initial)
    for c in s.chars() {
        if c.is_alphanumeric() {
            out.push(deaccent(c));
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Clé de regroupement d'une occurrence avec MBID : `mbid:<uuid>` (pivot
/// prioritaire, ADR 0002). L'UUID est normalisé en minuscules.
pub fn mbid_entry_key(mbid: &MusicBrainzId) -> String {
    format!("mbid:{}", mbid.0.to_lowercase())
}

/// Clé de regroupement heuristique (sans MBID) : titre/artiste/année
/// normalisés. L'année absente est notée `-`.
pub fn heuristic_entry_key(title: &str, artist: &str, year: Option<i64>) -> String {
    format!(
        "heur:{}|{}|{}",
        normalize_text(title),
        normalize_text(artist),
        year.map(|y| y.to_string()).unwrap_or_else(|| "-".into())
    )
}

/// Écart de durée (secondes) toléré entre deux copies d'une même piste (deux
/// encodages d'un même fichier s'arrondissent différemment).
pub const COPY_DURATION_TOLERANCE: i64 = 2;

/// Deux durées compatibles : proches, ou inconnue d'un côté.
fn durations_match(a: Option<i64>, b: Option<i64>) -> bool {
    !matches!((a, b), (Some(a), Some(b)) if (a - b).abs() > COPY_DURATION_TOLERANCE)
}

/// Sépare les morceaux sans MBID de même clé mais de durées différentes
/// (version live, radio…) : s'il y a plusieurs durées, chaque clé est suffixée
/// par la plus courte des siennes. Sans durée, la clé reste simple.
fn split_by_duration(set: &[IndexEntry], keys: &mut [String]) {
    let mut timed: BTreeMap<String, Vec<(i64, usize)>> = BTreeMap::new();
    for (i, e) in set.iter().enumerate() {
        if let (EntryKind::Track, None, Some(d)) = (e.kind, &e.mbid, e.media.duration) {
            // Un morceau rattaché à un groupe MBID a déjà passé le filtre.
            if keys[i].starts_with("heur:") {
                timed.entry(keys[i].clone()).or_default().push((d, i));
            }
        }
    }
    for (key, mut tracks) in timed {
        tracks.sort_unstable();
        let mut start = tracks[0].0;
        let clusters: Vec<(i64, usize)> = tracks
            .into_iter()
            .map(|(d, i)| {
                if d - start > COPY_DURATION_TOLERANCE {
                    start = d;
                }
                (start, i)
            })
            .collect();
        if clusters.first().map(|c| c.0) != clusters.last().map(|c| c.0) {
            for (start, i) in clusters {
                keys[i] = format!("{key}|d{start}");
            }
        }
    }
}

/// Affecte les clés de regroupement d'un ensemble d'occurrences de même
/// `(kind, titre, artiste)` normalisés (ADR 0002 option 2 : une occurrence
/// sans MBID prend la clé du groupe auquel l'heuristique la rattache). Le
/// résultat ne dépend pas de l'ordre de scan.
///
/// Une occurrence sans MBID rejoint, **d'un autre membre** seulement :
/// - le groupe MBID d'année compatible (égale, sinon absente d'un côté), le
///   même album départageant plusieurs candidats ; s'il en reste plusieurs
///   sans album commun (ou des artistes homonymes), aucun n'est choisi ;
/// - à défaut, et si son année est absente, le seul millésime connu.
///
/// Deux années différentes ne sont jamais rapprochées, ni deux morceaux de
/// durées différentes (hors MBID commun).
pub fn assign_entry_keys(set: &mut [IndexEntry]) {
    let mut keys: Vec<String> = set.iter().map(|e| entry_key_within(e, set)).collect();
    split_by_duration(set, &mut keys);
    for (e, key) in set.iter_mut().zip(keys) {
        e.entry_key = key;
    }
}

fn entry_key_within(e: &IndexEntry, set: &[IndexEntry]) -> String {
    if let Some(mbid) = &e.mbid {
        return mbid_entry_key(mbid);
    }
    let own = heuristic_entry_key(&e.title, &e.artist, e.year);
    // Titre sans aucun caractère alphanumérique (« !!! ») : rien à comparer.
    if normalize_text(&e.title).is_empty() {
        return own;
    }
    let others = || set.iter().filter(|c| c.member != e.member);
    let with_mbid = |year_ok: &dyn Fn(Option<i64>) -> bool| -> Vec<&IndexEntry> {
        others()
            .filter(|c| c.mbid.is_some() && year_ok(c.year))
            .filter(|c| {
                e.kind != EntryKind::Track || durations_match(e.media.duration, c.media.duration)
            })
            .collect()
    };
    let mut cands = with_mbid(&|y| y == e.year);
    if cands.is_empty() {
        cands = with_mbid(&|y| y.is_none() || e.year.is_none());
    }
    let album = normalize_text(&e.album);
    let same_album: Vec<&IndexEntry> = cands
        .iter()
        .copied()
        .filter(|c| normalize_text(&c.album) == album)
        .collect();
    let album_decides = e.kind != EntryKind::Artist && !same_album.is_empty();
    if album_decides {
        cands = same_album;
    }
    let mbid_keys: BTreeSet<String> = cands
        .iter()
        .filter_map(|c| c.mbid.as_ref().map(mbid_entry_key))
        .collect();
    if mbid_keys.len() == 1 || album_decides {
        if let Some(key) = mbid_keys.into_iter().next() {
            return key;
        }
    }
    if e.year.is_none() {
        let years: BTreeSet<i64> = others().filter_map(|c| c.year).collect();
        if let (1, Some(year)) = (years.len(), years.first()) {
            return heuristic_entry_key(&e.title, &e.artist, Some(*year));
        }
    }
    own
}

/// Coefficient de Sørensen–Dice sur les bigrammes de deux textes normalisés :
/// 1.0 si identiques, 0.0 si aucun bigramme commun. Pas de dépendance
/// externe (levenshtein non dispo sans toucher au Cargo.lock).
fn dice(a: &str, b: &str) -> f64 {
    let a = normalize_text(a);
    let b = normalize_text(b);
    if a == b {
        return 1.0;
    }
    let bigrams = |s: &str| -> Vec<(char, char)> {
        s.chars()
            .collect::<Vec<_>>()
            .windows(2)
            .map(|w| (w[0], w[1]))
            .collect()
    };
    let (ga, gb) = (bigrams(&a), bigrams(&b));
    if ga.is_empty() || gb.is_empty() {
        return 0.0;
    }
    let mut count = 0usize;
    let mut used = vec![false; gb.len()];
    for x in &ga {
        for (j, y) in gb.iter().enumerate() {
            if !used[j] && x == y {
                used[j] = true;
                count += 1;
                break;
            }
        }
    }
    2.0 * count as f64 / (ga.len() + gb.len()) as f64
}

/// Score de similarité entre deux occurrences, dans [0, 1], sur les trois
/// champs de l'heuristique de l'issue #10 : titre (0.5), artiste (0.3),
/// année (0.2). L'année vaut 1.0 si égale (ou absente des deux côtés),
/// 0.5 si absente d'un seul côté, 0.0 si différentes.
pub fn similarity(a: &IndexEntry, b: &IndexEntry) -> f64 {
    let title = dice(&a.title, &b.title);
    let artist = dice(&a.artist, &b.artist);
    let year = match (a.year, b.year) {
        (Some(x), Some(y)) if x == y => 1.0,
        (None, None) => 1.0,
        (None, Some(_)) | (Some(_), None) => 0.5,
        _ => 0.0,
    };
    W_TITLE * title + W_ARTIST * artist + W_YEAR * year
}

/// Un groupe de réconciliation : toutes les occurrences (provenances) d'un
/// même contenu, vu à la lecture par `entry_key`. **Vue, pas fusion** :
/// `occurrences` garde chaque ligne `(member, local_id)` intacte.
#[derive(Debug, Clone, Serialize)]
pub struct ContentGroup {
    /// Clé de regroupement — **interne** (ADR 0002) : jamais sérialisée dans
    /// les réponses API.
    #[serde(skip_serializing)]
    pub entry_key: String,
    /// MBID du groupe si au moins une occurrence en a un.
    pub mbid: Option<MusicBrainzId>,
    /// Statut du groupe : `exact_mbid` si MBID, sinon le plus prudent des
    /// occurrences (`weak_match` si au moins une est un match faible).
    pub status: MatchStatus,
    /// Meilleur score heuristique du groupe (None si `exact_mbid`).
    pub score: Option<f64>,
    /// Toutes les occurrences du contenu, avec leur provenance.
    pub occurrences: Vec<IndexEntry>,
}

/// Regroupe des entrées par `entry_key` (dédoublonnage inter-membres, critère
/// C2). Tri déterministe par `entry_key` ; `occurrences` triées par
/// `(member, local_id)`.
pub fn group_by_entry_key(entries: Vec<IndexEntry>) -> Vec<ContentGroup> {
    // `kind` dans la clé : un album et un morceau homonymes sont deux contenus.
    let mut by_key: HashMap<(EntryKind, String), Vec<IndexEntry>> = HashMap::new();
    for e in entries {
        let key = (e.kind, e.entry_key.clone());
        by_key.entry(key).or_default().push(e);
    }
    let mut groups: Vec<ContentGroup> = by_key
        .into_iter()
        .map(|((_, entry_key), mut occurrences)| {
            occurrences.sort_by(|a, b| {
                a.member
                    .0
                    .cmp(&b.member.0)
                    .then_with(|| a.local_id.0.cmp(&b.local_id.0))
            });
            let mbid = occurrences.iter().find_map(|e| e.mbid.clone());
            let status = if mbid.is_some() {
                MatchStatus::ExactMbid
            } else if occurrences
                .iter()
                .any(|e| e.match_status == MatchStatus::WeakMatch)
            {
                MatchStatus::WeakMatch
            } else {
                MatchStatus::Heuristic
            };
            let score = if status == MatchStatus::ExactMbid {
                None
            } else {
                occurrences
                    .iter()
                    .filter_map(|e| e.score)
                    .fold(None::<f64>, |acc, s| Some(acc.map_or(s, |a| a.max(s))))
            };
            ContentGroup {
                entry_key,
                mbid,
                status,
                score,
                occurrences,
            }
        })
        .collect();
    groups.sort_by(|a, b| a.entry_key.cmp(&b.entry_key));
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{LocalId, MemberId};

    fn entry(
        member: &str,
        local: &str,
        title: &str,
        artist: &str,
        year: Option<i64>,
        mbid: Option<&str>,
    ) -> IndexEntry {
        IndexEntry {
            kind: EntryKind::Track,
            mbid: mbid.map(|m| MusicBrainzId(m.into())),
            member: MemberId(member.into()),
            local_id: LocalId(local.into()),
            parent_local_id: None,
            title: title.into(),
            artist: artist.into(),
            album: "Al".into(),
            year,
            match_status: MatchStatus::Heuristic,
            entry_key: String::new(),
            score: None,
            media: Default::default(),
        }
    }

    #[test]
    fn normalisation_casse_accents_ponctuation() {
        assert_eq!(normalize_text("Héllo, Wörld!"), "hello world");
        assert_eq!(normalize_text("  The   Beatles  "), "the beatles");
        assert_eq!(normalize_text("AC/DC"), "ac dc");
        assert_eq!(normalize_text(""), "");
        assert_eq!(normalize_text("Ç É ß œuf"), "c e s ouf");
    }

    #[test]
    fn deaccent_balaye_toute_la_table_latin() {
        // Toute la plage Latin-1 Supplement + Latin Extended-A (hors '×' et
        // '÷', signes et non lettres) : chaque bras de la table est exécuté
        // et produit une lettre ascii minuscule.
        for c in '\u{00C0}'..='\u{017F}' {
            if matches!(c, '\u{00D7}' | '\u{00F7}') {
                continue;
            }
            let d = deaccent(c);
            assert!(
                d.is_ascii_lowercase(),
                "U+{:04X} {c:?} -> {d:?} n'est pas une lettre ascii minuscule",
                c as u32
            );
        }
        // Cas particuliers.
        assert_eq!(deaccent('Æ'), 'a');
        assert_eq!(deaccent('ß'), 's');
        assert_eq!(deaccent('œ'), 'o');
        assert_eq!(deaccent('Ç'), 'c');
        assert_eq!(deaccent('É'), 'e');
        assert_eq!(deaccent('A'), 'a', "pas de diacritique -> juste la casse");
    }

    #[test]
    fn cles_de_regroupement() {
        let mbid = MusicBrainzId("AB12CD-34".into());
        assert_eq!(mbid_entry_key(&mbid), "mbid:ab12cd-34");
        // Même contenu, casse/accents/ponctuation différents -> même clé heuristique.
        assert_eq!(
            heuristic_entry_key("Héllo, Wörld!", "Artiste A", Some(2020)),
            heuristic_entry_key("hello world", "artiste a", Some(2020))
        );
        // Année absente notée '-', et diffère d'une année présente.
        assert_ne!(
            heuristic_entry_key("t", "a", None),
            heuristic_entry_key("t", "a", Some(2020))
        );
    }

    #[test]
    fn score_identique_max_et_annee_differente_faible() {
        let a = entry("m1", "1", "Love Song", "Artiste A", Some(2020), None);
        let b = entry("m2", "2", "love song", "artiste a", Some(2020), None);
        assert!(
            (similarity(&a, &b) - 1.0).abs() < 1e-9,
            "mêmes champs normalisés = 1.0"
        );

        // Année différente : 0.5*1 + 0.3*1 + 0.2*0 = 0.8 < seuil -> match faible.
        let c = entry("m2", "3", "Love Song", "Artiste A", Some(1999), None);
        let s = similarity(&a, &c);
        assert!((s - 0.8).abs() < 1e-9, "score attendu 0.8, reçu {s}");
        assert!(s < WEAK_MATCH_THRESHOLD);

        // Année manquante d'un côté : 0.8 + 0.2*0.5 = 0.9 >= seuil.
        let d = entry("m2", "4", "Love Song", "Artiste A", None, None);
        let s = similarity(&a, &d);
        assert!(
            s >= WEAK_MATCH_THRESHOLD,
            "année manquante = match, score {s}"
        );

        // Titre très différent : score faible.
        let e = entry("m2", "5", "Autre chose", "Artiste A", Some(2020), None);
        assert!(similarity(&a, &e) < WEAK_MATCH_THRESHOLD);

        // Année absente des deux côtés : score_année = 1.0 -> score 1.0.
        let f = entry("m2", "6", "Love Song", "Artiste A", None, None);
        let g = entry("m1", "7", "love song", "artiste a", None, None);
        assert!((similarity(&f, &g) - 1.0).abs() < 1e-9);

        // Titres d'un seul caractère différents : aucun bigramme -> dice 0.0.
        let h = entry("m2", "8", "a", "Artiste A", Some(2020), None);
        let i = entry("m1", "9", "b", "Artiste A", Some(2020), None);
        let s = similarity(&h, &i);
        assert!(
            (s - (W_ARTIST + W_YEAR)).abs() < 1e-9,
            "dice titre = 0.0, score {s}"
        );
    }

    fn keys(mut set: Vec<IndexEntry>) -> Vec<String> {
        assign_entry_keys(&mut set);
        set.into_iter().map(|e| e.entry_key).collect()
    }

    #[test]
    fn sans_mbid_rejoint_le_groupe_mbid_d_un_autre_membre() {
        let k = keys(vec![
            entry("m1", "1", "T", "A", Some(2020), Some("x")),
            entry("m2", "2", "T", "A", Some(2020), None),
            entry("m2", "3", "T", "A", None, None),
        ]);
        assert_eq!(k, ["mbid:x", "mbid:x", "mbid:x"]);
    }

    #[test]
    fn annee_absente_rejoint_l_unique_millesime_connu() {
        let k = keys(vec![
            entry("m1", "1", "T", "A", Some(1992), None),
            entry("m2", "2", "T", "A", None, None),
        ]);
        assert_eq!(k[0], k[1]);
    }

    #[test]
    fn annees_differentes_ou_ambigues_restent_separees() {
        let k = keys(vec![
            entry("m1", "1", "T", "A", Some(1994), Some("x")),
            entry("m2", "2", "T", "A", Some(2011), None),
        ]);
        assert_ne!(k[0], k[1]);
        let k = keys(vec![
            entry("m1", "1", "T", "A", Some(1994), None),
            entry("m1", "2", "T", "A", Some(2011), None),
            entry("m2", "3", "T", "A", None, None),
        ]);
        assert_eq!(k[2], "heur:t|a|-");
    }

    #[test]
    fn sur_un_meme_membre_rien_n_est_rapproche() {
        let k = keys(vec![
            entry("m1", "1", "T", "A", Some(2020), Some("x")),
            entry("m1", "2", "T", "A", Some(2020), None),
        ]);
        assert_ne!(k[0], k[1]);
    }

    #[test]
    fn l_album_departage_plusieurs_mbid() {
        let on = |mut e: IndexEntry, album: &str| {
            e.album = album.into();
            e
        };
        let set = |album: &str| {
            vec![
                on(entry("m1", "1", "T", "A", None, Some("x")), "Original"),
                on(entry("m1", "2", "T", "A", None, Some("y")), "Compil"),
                on(entry("m2", "3", "T", "A", None, None), album),
            ]
        };
        assert_eq!(keys(set("Compil"))[2], "mbid:y");
        assert_eq!(keys(set("Autre"))[2], "heur:t|a|-");
    }

    #[test]
    fn regroupement_par_entry_key_sans_fusion() {
        let mut e1 = entry(
            "m1",
            "so-1",
            "Love Song",
            "Artiste A",
            Some(2020),
            Some("mbid-1"),
        );
        e1.entry_key = mbid_entry_key(&MusicBrainzId("mbid-1".into()));
        let mut e2 = entry(
            "m2",
            "so-9",
            "Love Song",
            "Artiste A",
            Some(2020),
            Some("mbid-1"),
        );
        e2.entry_key = mbid_entry_key(&MusicBrainzId("mbid-1".into()));
        let mut e3 = entry("m1", "so-2", "Solo", "Artiste B", None, None);
        e3.entry_key = heuristic_entry_key("Solo", "Artiste B", None);

        let groups = group_by_entry_key(vec![e2.clone(), e1.clone(), e3.clone()]);
        assert_eq!(groups.len(), 2, "deux groupes de contenu");
        let g = groups.iter().find(|g| g.mbid.is_some()).unwrap();
        assert_eq!(g.status, MatchStatus::ExactMbid);
        assert_eq!(g.score, None);
        assert_eq!(
            g.occurrences.len(),
            2,
            "les deux occurrences restent distinctes"
        );
        assert!(g
            .occurrences
            .iter()
            .any(|e| e.member.0 == "m1" && e.local_id.0 == "so-1"));
        assert!(g
            .occurrences
            .iter()
            .any(|e| e.member.0 == "m2" && e.local_id.0 == "so-9"));
        // Tri déterministe des occurrences par (member, local_id).
        assert_eq!(g.occurrences[0].member.0, "m1");

        // Même membre, deux local_id (deux occurrences du même groupe sur un
        // membre) + une occurrence weak_match : le groupe hérite du statut
        // le plus prudent (weak_match) et du meilleur score.
        let mut w1 = entry("m1", "so-2", "Solo", "Artiste B", None, None);
        w1.entry_key = heuristic_entry_key("Solo", "Artiste B", None);
        w1.match_status = MatchStatus::WeakMatch;
        w1.score = Some(0.8);
        let mut w2 = entry("m1", "so-3", "Solo", "Artiste B", None, None);
        w2.entry_key = w1.entry_key.clone();
        w2.match_status = MatchStatus::WeakMatch;
        w2.score = Some(0.7);
        let mut h1 = entry("m2", "so-8", "Solo", "Artiste B", None, None);
        h1.entry_key = w1.entry_key.clone();
        h1.match_status = MatchStatus::Heuristic;
        h1.score = Some(1.0);
        let groups = group_by_entry_key(vec![w2, h1, w1]);
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(
            g.status,
            MatchStatus::WeakMatch,
            "weak si au moins une occurrence weak"
        );
        assert!(
            (g.score.unwrap() - 1.0).abs() < 1e-9,
            "meilleur score du groupe"
        );
        // Tri par (member, local_id) : m1.so-2, m1.so-3, m2.so-8.
        let ids: Vec<(&str, &str)> = g
            .occurrences
            .iter()
            .map(|e| (e.member.0.as_str(), e.local_id.0.as_str()))
            .collect();
        assert_eq!(ids, vec![("m1", "so-2"), ("m1", "so-3"), ("m2", "so-8")]);
    }

    fn timed(member: &str, local: &str, duration: Option<i64>, mbid: Option<&str>) -> IndexEntry {
        let mut e = entry(member, local, "Intro", "A", Some(2000), mbid);
        e.media.duration = duration;
        e
    }

    #[test]
    fn durees_differentes_ne_sont_pas_le_meme_morceau() {
        let k = keys(vec![
            timed("m1", "a", Some(180), None),
            timed("m1", "b", Some(420), None),
            timed("m2", "c", Some(182), None),
            timed("m2", "d", None, None),
        ]);
        assert_eq!(k[0], k[2], "2 s d'écart : même morceau");
        assert_ne!(k[0], k[1]);
        assert_eq!(k[3], "heur:intro|a|2000", "durée inconnue : clé simple");
    }

    #[test]
    fn groupe_mbid_de_duree_differente_non_rejoint() {
        let k = keys(vec![
            timed("m1", "a", Some(180), Some("x")),
            timed("m2", "b", Some(420), None),
            timed("m2", "c", Some(181), None),
        ]);
        assert_ne!(k[1], k[0]);
        assert_eq!(k[2], k[0]);
    }
}
