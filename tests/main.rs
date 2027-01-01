//! Tests d'intégration réunis en un seul exécutable : un par fichier pesait
//! plusieurs Go dans `target/`. Un nouveau fichier de `tests/` se déclare ici.
//! Une suite : `cargo test --test main d2_browse`.
//!
//! À part, dans `Cargo.toml` : les suites qui installent un logger global.

mod common;

mod a5_subsonic_member;
mod admin;
mod admin_manage;
mod b1_cli;
mod b1_manifest;
mod b2_capabilities;
mod b3_health;
mod b4_notify;
mod c1_scan_incremental;
mod c2_reconciliation;
mod c4_stats;
mod c6_scan_lock;
mod client_integration;
mod d10_lyrics_spec;
mod d12_scrobble;
mod d13_favoris;
mod d14_playlists;
mod d15_file_signets;
mod d16_listes_communes;
mod d1_system;
mod d2_browse;
mod d3_search;
mod d4_cover_lyrics;
mod d5_capabilities;
mod d6_fanout;
mod d7_get_artists;
mod d9_no_p_forward;
mod e3_comptes_service;
mod e4_fallback_multi_instances;
mod e5_home_credential;
mod f2_cli_admin;
mod f4_stub_hors_lib;
mod facade_artist_info;
mod facade_user_scan;
mod fallback_rest;
mod fetch;
mod formpost;
mod numeric_ids;
mod sec_n5_direct_refuse;
mod subsonic_xml;
mod ultrasonic_compat;
mod videos;

/// `autotests = false` : un fichier oublié ne serait jamais exécuté.
#[test]
fn chaque_fichier_de_tests_est_declare() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let declared = [include_str!("main.rs"), include_str!("../Cargo.toml")].concat();
    for entry in std::fs::read_dir(root.join("tests")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let name = path.file_stem().unwrap().to_str().unwrap();
        assert!(
            declared.contains(&format!("\nmod {name};"))
                || declared.contains(&format!("\nname = \"{name}\"\n")),
            "tests/{name}.rs n'est déclaré ni dans tests/main.rs ni dans Cargo.toml"
        );
    }
}
