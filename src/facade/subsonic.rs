//! Enveloppe standard des réponses Subsonic (REST/JSON).

use serde_json::{json, Value};

/// Version de l'API exposée par la facade.
pub const API_VERSION: &str = "1.16.1";

/// Réponse `status: ok` : `{"subsonic-response": {"status":"ok", ...}}`.
pub fn ok(extra: Value) -> Value {
    envelope("ok", extra)
}

/// Réponse `status: failed` avec code d'erreur Subsonic.
pub fn failed(code: i64, message: &str) -> Value {
    envelope(
        "failed",
        json!({ "error": { "code": code, "message": message } }),
    )
}

/// Champs obligatoires de toute réponse OpenSubsonic, posés après `body` : la
/// réponse relayée d'un membre porte les siens, qui ne sont pas ceux du Hub.
fn envelope(status: &str, mut body: Value) -> Value {
    body["status"] = status.into();
    body["version"] = API_VERSION.into();
    body["type"] = "subnet".into();
    body["serverVersion"] = env!("CARGO_PKG_VERSION").into();
    body["openSubsonic"] = true.into();
    json!({ "subsonic-response": body })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn l_identite_du_hub_remplace_celle_du_membre_relaye() {
        let relayed = json!({ "type": "navidrome", "serverVersion": "0.58", "lyrics": {} });
        let sr = ok(relayed)["subsonic-response"].take();
        assert_eq!(sr["type"], "subnet");
        assert_eq!(sr["serverVersion"], env!("CARGO_PKG_VERSION"));
        assert_eq!(sr["lyrics"], json!({}));
    }
}
