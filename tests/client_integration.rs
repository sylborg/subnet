//! Tests d'intégration du client contre de vraies instances Navidrome et Gonic.
//!
//! Non exécutés par défaut (`#[ignore]`) : lancer avec
//! `cargo test --test client_integration -- --ignored`
//! et les variables d'environnement suivantes renseignées :
//!
//! ```text
//! SUBNET_TEST_NAVIDROME_URL=https://navidrome.example.tld
//! SUBNET_TEST_NAVIDROME_USER=alice
//! SUBNET_TEST_NAVIDROME_PASSWORD=secret        # auth token (MD5+salt)
//! SUBNET_TEST_NAVIDROME_APIKEY=...             # ou auth apiKey (prioritaire si présent)
//! SUBNET_TEST_GONIC_URL=http://gonic.example.tld:8080
//! SUBNET_TEST_GONIC_USER=bob
//! SUBNET_TEST_GONIC_PASSWORD=secret
//! SUBNET_TEST_GONIC_APIKEY=...
//! ```

use subnet::client::auth::Auth;
use subnet::client::models::AlbumListType;
use subnet::client::OpenSubsonicClient;

struct Target {
    name: &'static str,
    client: OpenSubsonicClient,
}

fn targets() -> Vec<Target> {
    let mut out = Vec::new();
    let mk = |name: &'static str, url: &str, user: &str, pass: &str, key: &str| {
        // apiKey prioritaire si présent (Navidrome : query param apiKey, sans u).
        let auth = if !key.is_empty() {
            Auth::api_key(key)
        } else {
            Auth::token(user, pass)
        };
        Target {
            name,
            client: OpenSubsonicClient::new(url, auth),
        }
    };
    let push = |out: &mut Vec<Target>, name: &'static str, url_var: &str, prefix: &str| {
        if let Ok(url) = std::env::var(url_var) {
            let key = std::env::var(format!("{prefix}_APIKEY")).unwrap_or_default();
            let user = std::env::var(format!("{prefix}_USER")).unwrap_or_default();
            let pass = std::env::var(format!("{prefix}_PASSWORD")).unwrap_or_default();
            out.push(mk(name, &url, &user, &pass, &key));
        }
    };
    push(
        &mut out,
        "navidrome",
        "SUBNET_TEST_NAVIDROME_URL",
        "SUBNET_TEST_NAVIDROME",
    );
    push(
        &mut out,
        "gonic",
        "SUBNET_TEST_GONIC_URL",
        "SUBNET_TEST_GONIC",
    );
    out
}

#[tokio::test]
#[ignore = "nécessite des instances Navidrome/Gonic (voir doc du fichier)"]
async fn against_real_servers() {
    let targets = targets();
    assert!(!targets.is_empty(), "aucune cible SUBNET_TEST_* définie");
    for t in targets {
        eprintln!("=== {} ({}) ===", t.name, t.client.base_url());

        // ping
        t.client
            .ping()
            .await
            .unwrap_or_else(|e| panic!("{}: ping: {e}", t.name));

        // getOpenSubsonicExtensions
        let exts = t
            .client
            .get_open_subsonic_extensions()
            .await
            .unwrap_or_else(|e| panic!("{}: extensions: {e}", t.name));
        eprintln!(
            "{}: extensions = {:?}",
            t.name,
            exts.iter().map(|e| &e.name).collect::<Vec<_>>()
        );

        // getArtists
        let artists = t
            .client
            .get_artists()
            .await
            .unwrap_or_else(|e| panic!("{}: getArtists: {e}", t.name));
        eprintln!(
            "{}: {} artiste(s)",
            t.name,
            artists.index.iter().map(|i| i.artist.len()).sum::<usize>()
        );

        // getAlbumList2
        let albums = t
            .client
            .get_album_list2(AlbumListType::AlphabeticalByName, 10, 0)
            .await
            .unwrap_or_else(|e| panic!("{}: getAlbumList2: {e}", t.name));
        eprintln!("{}: {} album(s)", t.name, albums.albums.len());

        // search3 (chaîne vide = tout le catalogue côté spec)
        let results = t
            .client
            .search3("", 10, 10, 10)
            .await
            .unwrap_or_else(|e| panic!("{}: search3: {e}", t.name));
        eprintln!(
            "{}: search3 → {} artiste(s), {} album(s), {} morceau(x)",
            t.name,
            results.artist.len(),
            results.album.len(),
            results.song.len()
        );

        // stream + getCoverArt sur le premier morceau trouvé
        if let Some(song) = results.song.first() {
            let resp = t
                .client
                .stream(&song.id, Some("bytes=0-1023"))
                .await
                .unwrap_or_else(|e| panic!("{}: stream {}: {e}", t.name, song.id));
            assert!(
                resp.status().is_success() || resp.status().as_u16() == 206,
                "{}: stream status {}",
                t.name,
                resp.status()
            );
            let bytes = resp.bytes().await.unwrap();
            assert!(!bytes.is_empty(), "{}: flux vide", t.name);
            eprintln!("{}: stream {} octets lus", t.name, bytes.len());

            // getCoverArt : cover du morceau, sinon id de l'album (Navidrome accepte les deux).
            let cover = song
                .cover_art
                .clone()
                .or_else(|| albums.albums.first().map(|a| a.id.clone()));
            if let Some(cover) = cover {
                match t.client.get_cover_art(&cover, Some(300)).await {
                    Ok(art) => {
                        assert!(!art.is_empty(), "{}: cover vide", t.name);
                        eprintln!("{}: cover art {} octets", t.name, art.len());
                    }
                    // Code 70 = pas de cover disponible côté serveur : dégradation propre.
                    Err(subnet::client::ClientError::Subsonic { code: 70, .. }) => {
                        eprintln!("{}: pas de cover art pour {cover} (code 70)", t.name);
                    }
                    Err(e) => panic!("{}: getCoverArt {cover}: {e}", t.name),
                }
            }
        }
    }
}
