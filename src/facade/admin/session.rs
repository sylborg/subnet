//! Sessions de l'interface d'administration (ADR 0009) : jeton aléatoire remis
//! en cookie, gardé en mémoire. Un redémarrage déconnecte tout le monde.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use rand_core::{OsRng, RngCore};
use sha2::{Digest, Sha256};

/// Durée d'une session à compter de la connexion.
pub const TTL: Duration = Duration::from_secs(8 * 3600);

/// Empreinte du jeton → (administrateur, échéance). La recherche porte sur
/// l'empreinte : sa durée n'apprend rien du jeton.
#[derive(Default)]
pub struct Sessions(Mutex<HashMap<[u8; 32], (String, Instant)>>);

impl Sessions {
    /// Ouvre une session et retourne son jeton.
    pub fn open(&self, admin: &str, now: Instant) -> String {
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let token = hex::encode(bytes);
        let mut sessions = self.0.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, (_, expires)| *expires > now);
        sessions.insert(digest(&token), (admin.to_string(), now + TTL));
        token
    }

    pub fn admin(&self, token: &str, now: Instant) -> Option<String> {
        let sessions = self.0.lock().unwrap_or_else(|e| e.into_inner());
        sessions
            .get(&digest(token))
            .filter(|(_, expires)| *expires > now)
            .map(|(admin, _)| admin.clone())
    }

    /// Ferme toutes les sessions de `user` : mot de passe changé, compte supprimé.
    pub fn close_user(&self, user: &str) {
        let mut sessions = self.0.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, (name, _)| name != user);
    }

    pub fn close(&self, token: &str) {
        let mut sessions = self.0.lock().unwrap_or_else(|e| e.into_inner());
        sessions.remove(&digest(token));
    }
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn une_session_expire() {
        let sessions = Sessions::default();
        let start = Instant::now();
        let token = sessions.open("alice", start);
        assert_eq!(
            sessions.admin(&token, start + TTL - Duration::from_secs(1)),
            Some("alice".into())
        );
        assert_eq!(sessions.admin(&token, start + TTL), None);
    }
}
