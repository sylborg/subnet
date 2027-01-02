//! Comptes et bibliothèques gérés depuis `/admin` (ADR 0014).

use crate::common;

use std::path::PathBuf;

use common::*;
use reqwest::StatusCode;
use subnet::accounts::Managed;
use subnet::app::AppState;
use subnet::config::{Config, UserConfig};
use subnet::domain::MemberId;
use subnet::identity::HubUser;

const NEW_PASS: &str = "nouveau-mot-de-passe";

/// Nom, champs qui changent, motif attendu.
type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a str);

struct Hub {
    url: String,
    state: AppState,
    config: Config,
    cookie: String,
}

impl Hub {
    async fn new(tag: &str) -> Self {
        Self::with_alice(tag, |_| ()).await
    }

    /// `change` : ce que `config.toml` dit d'alice, l'administratrice.
    async fn with_alice(tag: &str, change: impl FnOnce(&mut UserConfig)) -> Self {
        let (a, _) = spawn_stub(false).await;
        let env = format!("SUBNET_TEST_GERER_{}", tag.to_ascii_uppercase());
        std::env::set_var(&env, STUB_PASSWORD);
        let member = manifest_member("a", &a, pure_credential(&env));
        let mut config = config_with_members(vec![member], tag, 3600);
        config.users[0].admin = true;
        change(&mut config.users[0]);
        let key = format!("{}.cle", config.manifest_path);
        std::fs::write(&key, "la phrase que j'ai choisie\n").unwrap();
        config.accounts_key_file = Some(key);
        let (url, state) = hub_from_config(config.clone()).await;
        let mut hub = Self {
            url,
            state,
            config,
            cookie: String::new(),
        };
        hub.cookie = hub.login("/admin/connexion", "alice", ALICE_PASS).await.1;
        hub
    }

    /// Statut et cookie obtenus.
    async fn login(&self, path: &str, name: &str, password: &str) -> (StatusCode, String) {
        let answer = http_no_redirect()
            .post(format!("{}{path}", self.url))
            .header("Origin", &self.url)
            .form(&[("username", name), ("password", password)])
            .send()
            .await
            .unwrap();
        let cookie = answer.headers().get("set-cookie");
        let cookie = cookie.map_or("", |c| c.to_str().unwrap());
        let cookie = cookie.split(';').next().unwrap_or("").to_string();
        (answer.status(), cookie)
    }

    async fn post(&self, path: &str, fields: &[(&str, &str)]) -> (StatusCode, String) {
        let answer = http_no_redirect()
            .post(format!("{}/admin/{path}", self.url))
            .header("Cookie", &self.cookie)
            .header("Origin", &self.url)
            .form(fields)
            .send()
            .await
            .unwrap();
        (answer.status(), answer.text().await.unwrap())
    }

    async fn page(&self) -> String {
        let answer = reqwest::Client::new()
            .get(format!("{}/admin", self.url))
            .header("Cookie", &self.cookie)
            .send();
        answer.await.unwrap().text().await.unwrap()
    }

    /// Crée un compte ; `extra` complète ou remplace les champs ordinaires.
    async fn create(&self, name: &str, extra: &[(&str, &str)]) -> (StatusCode, String) {
        let mut fields = vec![
            ("action", "creer"),
            ("name", name),
            ("password", NEW_PASS),
            ("password_again", NEW_PASS),
            ("admin_password", ALICE_PASS),
        ];
        fields.retain(|(k, _)| extra.iter().all(|(e, _)| e != k));
        fields.extend(extra);
        self.post("comptes", &fields).await
    }

    async fn add(&self, id: &str, url: &str, secret: &str) -> (StatusCode, String) {
        let fields = [
            ("action", "ajouter"),
            ("id", id),
            ("url", url),
            ("service_user", "subnet"),
            ("credential_type", "password"),
            ("secret", secret),
            ("admin_password", ALICE_PASS),
        ];
        self.post("bibliotheques", &fields).await
    }

    async fn rest_status(&self, name: &str, password: &str) -> u16 {
        let url = rest_as(&self.url, "ping", "", &auth_q(name, password));
        get_json_status(&reqwest::Client::new(), &url).await.0
    }

    /// Hub relancé avec les mêmes fichiers (base à part : le premier tourne).
    async fn restarted(&self) -> AppState {
        let mut config = self.config.clone();
        config.database_url = config_with_members(vec![], "g_relance", 3600).database_url;
        build_state(config).await
    }

    /// Contenu déchiffré du fichier des comptes.
    fn saved(&self) -> String {
        serde_json::to_string(&Managed::load(&self.config).unwrap()).unwrap()
    }

    fn secrets_file(&self) -> PathBuf {
        PathBuf::from(&self.config.manifest_path).with_extension("comptes")
    }
}

/// Un échec annoncé ne laisse pas la bibliothèque à moitié enregistrée.
#[tokio::test]
async fn base_en_echec_la_bibliotheque_n_est_pas_enregistree() {
    use sea_orm::{sea_query::Table, ConnectionTrait, Database};

    let hub = Hub::new("g_base").await;
    let (b, _) = spawn_stub(false).await;
    let manifest = std::fs::read(&hub.config.manifest_path).unwrap();
    let db = Database::connect(&hub.config.database_url).await.unwrap();
    db.execute(Table::drop().table("member_states"))
        .await
        .unwrap();

    let (status, _) = hub.add("b", &b, STUB_PASSWORD).await;

    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(!hub.secrets_file().exists());
    assert_eq!(std::fs::read(&hub.config.manifest_path).unwrap(), manifest);
}

#[tokio::test]
async fn sans_le_mot_de_passe_rien_ne_change() {
    let hub = Hub::new("g_reauth").await;
    let (b, _) = spawn_stub(false).await;
    let manifest = std::fs::read(&hub.config.manifest_path).unwrap();
    let account = hub.create("lea", &[("admin_password", "faux")]).await;
    let library = [
        ("action", "ajouter"),
        ("id", "b"),
        ("url", b.as_str()),
        ("service_user", "subnet"),
        ("credential_type", "password"),
        ("secret", STUB_PASSWORD),
        ("admin_password", "faux"),
    ];
    let library = hub.post("bibliotheques", &library).await;
    for (status, page) in [account, library] {
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(page.contains("mot de passe Subnet du compte « alice »"));
    }
    assert!(!hub.secrets_file().exists());
    assert_eq!(std::fs::read(&hub.config.manifest_path).unwrap(), manifest);

    // Sans session, ou depuis un autre site : même le bon mot de passe est ignoré.
    for (cookie, origin, expected) in [
        ("", hub.url.as_str(), StatusCode::SEE_OTHER),
        (
            &hub.cookie,
            "https://ailleurs.example",
            StatusCode::FORBIDDEN,
        ),
    ] {
        let form = [
            ("action", "creer"),
            ("name", "lea"),
            ("password", NEW_PASS),
            ("password_again", NEW_PASS),
            ("admin_password", ALICE_PASS),
        ];
        let answer = http_no_redirect()
            .post(format!("{}/admin/comptes", hub.url))
            .header("Cookie", cookie)
            .header("Origin", origin)
            .form(&form)
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), expected);
    }
    assert!(!hub.secrets_file().exists());
}

#[tokio::test]
async fn compte_cree_a_chaud_garde_au_redemarrage_puis_supprime() {
    let hub = Hub::new("g_compte").await;
    assert_eq!(hub.rest_status("lea", NEW_PASS).await, 401);
    let home = [("home_member", "a"), ("home_password", STUB_PASSWORD)];
    let (status, page) = hub.create("lea", &home).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{page}");
    assert_eq!(hub.rest_status("lea", NEW_PASS).await, 200);
    let page = hub.page().await;
    assert!(page.contains("<h2>lea</h2><p>Membre</p><p>Favoris et écoutes enregistrés sur a"));
    assert!(!page.contains(NEW_PASS) && !page.contains(STUB_PASSWORD));
    // Simple membre : pas d'administration.
    let (status, _) = hub.login("/admin/connexion", "lea", NEW_PASS).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(hub.secrets_file()).unwrap().permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }
    let again = hub.restarted().await;
    assert!(again.accounts().check_password("lea", NEW_PASS));

    // Nouveau mot de passe : l'ancien ne vaut plus.
    let change = [
        ("action", "mot_de_passe"),
        ("name", "lea"),
        ("password", "encore-un-autre"),
        ("password_again", "encore-un-autre"),
        ("admin_password", ALICE_PASS),
    ];
    assert_eq!(hub.post("comptes", &change).await.0, StatusCode::SEE_OTHER);
    assert_eq!(hub.rest_status("lea", NEW_PASS).await, 401);
    assert_eq!(hub.rest_status("lea", "encore-un-autre").await, 200);

    let delete = [
        ("action", "supprimer"),
        ("name", "lea"),
        ("admin_password", ALICE_PASS),
    ];
    assert_eq!(hub.post("comptes", &delete).await.0, StatusCode::SEE_OTHER);
    assert_eq!(hub.rest_status("lea", "encore-un-autre").await, 401);
    let file = hub.saved();
    assert!(!file.contains(STUB_PASSWORD), "accès du compte oublié");
}

#[tokio::test]
async fn mot_de_passe_change_ferme_les_sessions_d_administration() {
    let mut hub = Hub::new("g_sessions").await;
    let (status, page) = hub.create("lea", &[("admin", "oui")]).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{page}");
    hub.cookie = hub.login("/admin/connexion", "lea", NEW_PASS).await.1;
    assert!(hub.page().await.contains("<h2>lea</h2>"), "session ouverte");
    hub.state
        .change_password("lea", "encore-un-autre")
        .await
        .unwrap();
    assert!(!hub.page().await.contains("<h2>lea</h2>"), "session fermée");
}

/// alice vient de `config.toml` : son rattachement se change quand même, et
/// l'emporte sur celui du fichier après un redémarrage.
#[tokio::test]
async fn rattachement_d_un_compte_de_config_toml_change_a_chaud() {
    let env = "SUBNET_TEST_GERER_G_RATTACHE";
    let hub = Hub::with_alice("g_rattache", |alice| {
        alice.home_member = Some("a".into());
        alice.home_credential = Some(pure_credential(env));
    })
    .await;
    let (b, _) = spawn_stub(false).await;
    assert_eq!(
        hub.add("b", &b, STUB_PASSWORD).await.0,
        StatusCode::SEE_OTHER
    );
    let home_of = |state: &AppState| {
        let accounts = state.accounts();
        let home = accounts.identity.home_of(&HubUser("alice".into()));
        home.map(|h| (h.member.0.clone(), h.user_on_member.clone()))
    };
    assert_eq!(home_of(&hub.state), Some(("a".into(), "alice".into())));
    let attach = async |member: &str, password: &str| {
        let fields = [
            ("action", "rattachement"),
            ("name", "alice"),
            ("home_member", member),
            ("home_user", if member.is_empty() { "" } else { "subnet" }),
            ("home_password", password),
            ("admin_password", ALICE_PASS),
        ];
        hub.post("comptes", &fields).await
    };

    // Accès refusé par la bibliothèque : rien ne change.
    let (status, page) = attach("b", "faux").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(page.contains("refuse ce compte"));
    assert_eq!(home_of(&hub.state), Some(("a".into(), "alice".into())));

    let (status, page) = attach("b", STUB_PASSWORD).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{page}");
    let moved = Some(("b".into(), "subnet".into()));
    assert_eq!(home_of(&hub.state), moved);
    assert_eq!(home_of(&hub.restarted().await), moved);
    // La protection suit le rattachement en vigueur.
    let (a, b) = (MemberId("a".into()), MemberId("b".into()));
    let refused = hub.state.set_member_enabled(&b, false).await.unwrap_err();
    assert!(refused.to_string().contains("alice"), "{refused}");
    hub.state.set_member_enabled(&a, false).await.unwrap();

    // « Aucune » l'emporte aussi, et l'accès est oublié.
    assert_eq!(attach("", "").await.0, StatusCode::SEE_OTHER);
    assert_eq!(home_of(&hub.state), None);
    assert_eq!(home_of(&hub.restarted().await), None);
    let file = hub.saved();
    assert!(!file.contains("SUBNET_WEB_HOME"), "{file}");
}

#[tokio::test]
async fn comptes_impossibles_refuses() {
    let hub = Hub::new("g_refus").await;
    let wrong_home = [("home_member", "a"), ("home_password", "faux")];
    let no_home = [("home_member", "zz"), ("home_password", "x")];
    let short = [("password", "court"), ("password_again", "court")];
    let cases: [Case; 7] = [
        ("alice", &[], "existe déjà"),
        ("*", &[], "lettres, chiffres"),
        ("<b>", &[], "&lt;b&gt;"),
        ("lea", &short, "caractères au moins"),
        ("lea", &[("password_again", "different-long")], "différents"),
        ("lea", &wrong_home, "refuse ce compte"),
        ("lea", &no_home, "membre inconnu"),
    ];
    for (name, extra, expected) in cases {
        let (status, page) = hub.create(name, extra).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{name} {expected}");
        assert!(page.contains(expected), "{name} {expected}");
    }
    assert!(!hub.secrets_file().exists());
    // Un compte de config.toml ne se change pas ici, ni celui qui est connecté.
    for (action, expected) in [
        ("mot_de_passe", "config.toml"),
        ("supprimer", "tu es connecté"),
    ] {
        let fields = [
            ("action", action),
            ("name", "alice"),
            ("password", NEW_PASS),
            ("password_again", NEW_PASS),
            ("admin_password", ALICE_PASS),
        ];
        let (status, page) = hub.post("comptes", &fields).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(page.contains(expected), "{expected}");
    }
}

#[tokio::test]
async fn bibliotheque_ajoutee_a_chaud_scannee_et_gardee_au_redemarrage() {
    let hub = Hub::new("g_biblio").await;
    let (b, _) = spawn_stub(false).await;
    let (status, page) = hub.add("b", &b, STUB_PASSWORD).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{page}");
    let id = MemberId("b".into());
    let mut count = 0;
    for _ in 0..100 {
        count = hub.state.store.count_member(&id).await.unwrap();
        if count > 0 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(count > 0, "nouvelle bibliothèque scannée sans redémarrer");
    let page = hub.page().await;
    assert!(
        page.find("<h2>a</h2>") < page.find("<h2>b</h2>"),
        "à la suite"
    );
    let manifest = std::fs::read_to_string(&hub.config.manifest_path).unwrap();
    assert!(!manifest.contains(STUB_PASSWORD), "manifeste sans secret");
    let again = hub.restarted().await;
    assert!(again.registry.get(&id).await.is_some());

    // Une bibliothèque de rattachement créée ici est protégée comme les autres.
    let home = [("home_member", "b"), ("home_password", STUB_PASSWORD)];
    assert_eq!(hub.create("lea", &home).await.0, StatusCode::SEE_OTHER);
    let refused = hub.state.remove_member(&id).await.unwrap_err();
    assert!(refused.to_string().contains("lea"), "{refused}");
    hub.state.delete_account("lea").await.unwrap();
    hub.state.remove_member(&id).await.unwrap();
    let file = hub.saved();
    assert!(!file.contains(STUB_PASSWORD), "accès oublié avec elle");
}

#[tokio::test]
async fn bibliotheque_impossible_refusee_et_acces_change() {
    let hub = Hub::new("g_acces").await;
    let (b, _) = spawn_stub(false).await;
    let a = hub.state.registry.members().await[0].url.clone();
    let cases = [
        ("b", b.as_str(), "faux", "refuse ce compte"),
        ("b", "http://127.0.0.1:1", STUB_PASSWORD, "ne répond pas"),
        ("b", "http://169.254.169.254", STUB_PASSWORD, "refusée"),
        (
            "b",
            "http://musique.example.com",
            STUB_PASSWORD,
            "https requis",
        ),
        ("a", b.as_str(), STUB_PASSWORD, "existe déjà"),
        ("b", a.as_str(), STUB_PASSWORD, "déjà celle de"),
        ("b.c", b.as_str(), STUB_PASSWORD, "lettres, chiffres"),
    ];
    for (id, url, secret, expected) in cases {
        let (status, page) = hub.add(id, url, secret).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{expected}");
        assert!(page.contains(expected), "{expected}");
    }
    assert!(!hub.secrets_file().exists());

    // Nouvelle adresse de « a » : prise en compte tout de suite.
    let change = [
        ("action", "modifier"),
        ("id", "a"),
        ("url", b.as_str()),
        ("service_user", "subnet"),
        ("credential_type", "password"),
        ("secret", STUB_PASSWORD),
        ("admin_password", ALICE_PASS),
    ];
    let (status, page) = hub.post("bibliotheques", &change).await;
    assert_eq!(status, StatusCode::SEE_OTHER, "{page}");
    assert_eq!(hub.state.registry.members().await[0].url, b);
    let again = hub.restarted().await;
    assert_eq!(again.registry.members().await[0].url, b);
}

#[tokio::test]
async fn aucun_mot_de_passe_lisible_sur_le_disque() {
    let hub = Hub::new("g_chiffre").await;
    let home = [("home_member", "a"), ("home_password", STUB_PASSWORD)];
    assert_eq!(hub.create("lea", &home).await.0, StatusCode::SEE_OTHER);
    let saved = hub.saved();
    assert!(saved.contains(NEW_PASS) && saved.contains(STUB_PASSWORD));
    let file = std::fs::read(hub.secrets_file()).unwrap();
    for text in [NEW_PASS, STUB_PASSWORD, "lea"] {
        let found = file.windows(text.len()).any(|w| w == text.as_bytes());
        assert!(!found, "{text} lisible");
    }

    // Autre clé, ou plus de clé : le Hub refuse de démarrer, il n'oublie rien.
    let mut config = hub.config.clone();
    std::fs::write(
        config.accounts_key_file.as_ref().unwrap(),
        "une autre phrase choisie",
    )
    .unwrap();
    let error = AppState::build(config.clone()).await.err().unwrap();
    assert!(error.to_string().contains("autre clé"), "{error}");
    config.accounts_key_file = None;
    let error = AppState::build(config).await.err().unwrap();
    assert!(error.to_string().contains("accounts_key_file"), "{error}");
}

#[tokio::test]
async fn sans_cle_de_chiffrement_rien_n_est_enregistre() {
    let mut hub = Hub::new("g_sans_cle").await;
    hub.config.accounts_key_file = None;
    (hub.url, hub.state) = hub_from_config(hub.config.clone()).await;
    hub.cookie = hub.login("/admin/connexion", "alice", ALICE_PASS).await.1;
    let page = hub.page().await;
    assert!(page.contains("accounts_key_file") && !page.contains("/admin/comptes"));
    let (b, _) = spawn_stub(false).await;
    for (status, page) in [
        hub.create("lea", &[]).await,
        hub.add("b", &b, STUB_PASSWORD).await,
    ] {
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(page.contains("accounts_key_file absent"));
    }
    assert!(!hub.secrets_file().exists());
}
