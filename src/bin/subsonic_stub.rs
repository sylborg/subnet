//! Binaire autonome : stub Subsonic 1.13+ pur (fixture de test, issue #29).
//!
//! Permet de valider le Hub depuis un **vrai client Subsonic** (Feishin,
//! DSub…) sans NAS : le Hub pointe sur ce stub comme unique membre feuille,
//! et le client parle au Hub comme à un Subsonic ordinaire.
//!
//! ```text
//! cargo run --bin subsonic_stub -- --listen 127.0.0.1:4599 --password stub-password
//! ```
//!
//! Compte de service attendu côté Hub : `service_user` quelconque,
//! `password` = le `--password` du stub (auth token legacy `u`/`s`/`t`).

use std::net::SocketAddr;
use std::str::FromStr;

use clap::Parser;

#[derive(Parser)]
#[command(
    name = "subsonic-stub",
    about = "Stub Subsonic 1.13+ pur (noyau uniquement, pas d'extensions OpenSubsonic)"
)]
struct Cli {
    /// Adresse d'écoute du stub.
    #[arg(long, env = "SUBSONIC_STUB_LISTEN", default_value = "127.0.0.1:4599")]
    listen: String,
    /// Mot de passe du compte de service (auth token `t = md5(password+salt)`).
    #[arg(long, env = "SUBSONIC_STUB_PASSWORD", default_value = "stub-password")]
    password: String,
    /// Mode OpenSubsonic : annonce des extensions (`getOpenSubsonicExtensions`)
    /// et auth `apiKey` acceptée. Par défaut : Subsonic pur (noyau 1.13+).
    #[arg(long, env = "SUBSONIC_STUB_OPEN_SUBSONIC", default_value_t = false)]
    open_subsonic: bool,
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cli = Cli::parse();
    let addr = SocketAddr::from_str(&cli.listen)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let (url, state) =
        subnet::subsonic_stub::spawn_with(addr, &cli.password, cli.open_subsonic).await;
    tracing::info!(
        url = %url,
        open_subsonic = cli.open_subsonic,
        "stub démarré (mode Subsonic 1.13 pur si open_subsonic=false)"
    );
    // Boucle d'affichage des endpoints appelés (utile en test manuel).
    let mut seen = 0usize;
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        let called = state.called_endpoints();
        for ep in &called[seen.min(called.len())..] {
            tracing::info!(endpoint = %ep, "appel reçu");
        }
        seen = called.len();
    }
}
