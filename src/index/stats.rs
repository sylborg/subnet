//! Statistiques de l'index global — vue d'ensemble pour l'opérateur
//! (issue #12 / C4, milestone J4 « C'est vivable »).
//!
//! **Sans dépendance lourde** : les compteurs viennent du query builder
//! SeaORM (`COUNT` / `COUNT DISTINCT` / `GROUP BY … HAVING`, voir
//! [`crate::index::store`]), et l'affichage est un formatage `String` aligné
//! à la main — aucune crate de tableau ni de stats.
//!
//! Ce qui doit être **visible d'un coup d'œil** (critères C4) :
//! - albums / artistes **par membre** ;
//! - **taux de couverture MBID** (global et par membre) — le pivot de
//!   réconciliation (invariant §5), le reste étant du mode dégradé tracé ;
//! - **doublons inter-membres** : groupes de réconciliation (`entry_key`,
//!   issue #10) présents sur plus d'un membre.
//!
//! Exposé par la CLI `subnet index stats` (lecture seule de la base, aucun membre
//! contacté) via [`format_index_stats`].

use serde::Serialize;

use crate::domain::MemberId;

/// Statistiques d'un membre (une ligne du tableau « par membre »).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemberIndexStats {
    pub member: MemberId,
    /// Entrées indexées (morceaux).
    pub entries: i64,
    /// Albums distincts (colonne `album`).
    pub albums: i64,
    /// Artistes distincts (colonne `artist`).
    pub artists: i64,
    /// Entrées avec un `musicBrainzId`.
    pub with_mbid: i64,
    /// Taux de couverture MBID en % (`with_mbid / entries * 100`, 0 si vide).
    pub mbid_coverage_pct: f64,
    pub exact_mbid: i64,
    pub heuristic: i64,
    pub weak_match: i64,
}

/// Un groupe de réconciliation présent sur **plusieurs membres**
/// (doublon inter-membres, issue #10 / C2).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DuplicateGroup {
    /// Clé de regroupement — **interne** (ADR 0002), jamais affichée telle
    /// quelle : on affiche `label`.
    #[serde(skip)]
    pub entry_key: String,
    /// Identifiant lisible : le MBID s'il est connu, sinon
    /// `titre | artiste | année`.
    pub label: String,
    /// Nombre de membres distincts détenant le contenu.
    pub members: i64,
    /// Nombre total d'occurrences (toutes provenances conservées — aucune
    /// fusion destructive, critère C2).
    pub occurrences: i64,
}

/// Statistiques globales de l'index.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IndexStats {
    pub total_entries: i64,
    pub total_albums: i64,
    pub total_artists: i64,
    pub with_mbid: i64,
    /// Couverture MBID globale en %.
    pub mbid_coverage_pct: f64,
    /// Contenus réconciliés (groupes `entry_key` distincts).
    pub groups: i64,
    /// Groupes présents sur > 1 membre (doublons inter-membres).
    pub duplicate_groups: i64,
    pub weak_matches: i64,
    pub members: Vec<MemberIndexStats>,
    /// Détail des doublons (limité, trié par nombre de membres desc).
    pub duplicates: Vec<DuplicateGroup>,
}

/// Formate les statistiques pour la CLI `subnet index stats` (tableau texte aligné,
/// aucune dépendance).
pub fn format_index_stats(stats: &IndexStats) -> String {
    let mut out = String::new();
    let degraded = stats.total_entries - stats.with_mbid;
    out.push_str(&format!(
        "index global : {} entrées, {} albums, {} artistes\n",
        stats.total_entries, stats.total_albums, stats.total_artists
    ));
    out.push_str(&format!(
        "couverture MBID : {:.1}% ({} entrées avec musicBrainzId) — {} en mode dégradé (heuristique/match faible)\n",
        stats.mbid_coverage_pct, stats.with_mbid, degraded
    ));
    out.push_str(&format!(
        "groupes de réconciliation : {} contenus, dont {} doublon(s) inter-membres, {} match(s) faible(s)\n",
        stats.groups, stats.duplicate_groups, stats.weak_matches
    ));

    out.push_str("\npar membre :\n");
    if stats.members.is_empty() {
        out.push_str("  (aucune entrée indexée — lancer `subnet scan`)\n");
    } else {
        out.push_str(&format!(
            "  {:<16} {:>8} {:>7} {:>8} {:>6} {:>6} {:>5} {:>5}\n",
            "membre", "entrées", "albums", "artistes", "mbid%", "exact", "heur", "weak"
        ));
        for m in &stats.members {
            out.push_str(&format!(
                "  {:<16} {:>8} {:>7} {:>8} {:>5.1} {:>6} {:>5} {:>5}\n",
                m.member.0,
                m.entries,
                m.albums,
                m.artists,
                m.mbid_coverage_pct,
                m.exact_mbid,
                m.heuristic,
                m.weak_match
            ));
        }
    }

    out.push_str(&format!(
        "\ndoublons inter-membres ({}) :\n",
        stats.duplicate_groups
    ));
    if stats.duplicates.is_empty() {
        out.push_str("  aucun\n");
    } else {
        for d in &stats.duplicates {
            out.push_str(&format!(
                "  - {} : {} membre(s), {} occurrence(s)\n",
                d.label, d.members, d.occurrences
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats_example() -> IndexStats {
        IndexStats {
            total_entries: 10,
            total_albums: 2,
            total_artists: 2,
            with_mbid: 2,
            mbid_coverage_pct: 20.0,
            groups: 5,
            duplicate_groups: 2,
            weak_matches: 0,
            members: vec![
                MemberIndexStats {
                    member: MemberId("m1".into()),
                    entries: 5,
                    albums: 2,
                    artists: 2,
                    with_mbid: 1,
                    mbid_coverage_pct: 20.0,
                    exact_mbid: 1,
                    heuristic: 4,
                    weak_match: 0,
                },
                MemberIndexStats {
                    member: MemberId("m2".into()),
                    entries: 5,
                    albums: 2,
                    artists: 2,
                    with_mbid: 1,
                    mbid_coverage_pct: 20.0,
                    exact_mbid: 1,
                    heuristic: 4,
                    weak_match: 0,
                },
            ],
            duplicates: vec![
                DuplicateGroup {
                    entry_key: "mbid:mbid-song-1".into(),
                    label: "mbid-song-1".into(),
                    members: 2,
                    occurrences: 2,
                },
                DuplicateGroup {
                    entry_key: "heur:song sans mbid|artiste a|2020".into(),
                    label: "Song Sans Mbid | Artiste A | 2020".into(),
                    members: 2,
                    occurrences: 2,
                },
            ],
        }
    }

    /// Critère C4 « visible d'un coup d'œil » : le rendu texte contient la
    /// couverture MBID, le tableau par membre et les doublons — et jamais la
    /// clé interne `entry_key`.
    #[test]
    fn format_stats_affiche_couverture_membre_et_doublons() {
        let s = format_index_stats(&stats_example());
        assert!(
            s.contains("couverture MBID : 20.0% (2 entrées avec musicBrainzId)"),
            "{s}"
        );
        assert!(s.contains("doublon(s) inter-membres"), "{s}");
        assert!(s.contains("m1"), "{s}");
        assert!(s.contains("m2"), "{s}");
        assert!(
            s.contains("mbid-song-1 : 2 membre(s), 2 occurrence(s)"),
            "{s}"
        );
        assert!(s.contains("Song Sans Mbid | Artiste A | 2020"), "{s}");
        assert!(
            !s.contains("heur:song sans mbid"),
            "clé interne jamais affichée: {s}"
        );
    }

    #[test]
    fn format_stats_index_vide() {
        let s = format_index_stats(&IndexStats {
            total_entries: 0,
            total_albums: 0,
            total_artists: 0,
            with_mbid: 0,
            mbid_coverage_pct: 0.0,
            groups: 0,
            duplicate_groups: 0,
            weak_matches: 0,
            members: vec![],
            duplicates: vec![],
        });
        assert!(s.contains("0 entrées"), "{s}");
        assert!(s.contains("aucune entrée indexée"), "{s}");
        assert!(s.contains("aucun\n"), "{s}");
    }
}
