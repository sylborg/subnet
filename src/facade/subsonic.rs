//! Enveloppe standard des réponses Subsonic (REST/JSON).

use serde_json::{json, Value};

/// Version de l'API exposée par la facade.
pub const API_VERSION: &str = "1.16.1";

/// Réponse `status: ok` : `{"subsonic-response": {"status":"ok", ...}}`.
pub fn ok(extra: Value) -> Value {
    let mut response = json!({
        "subsonic-response": { "status": "ok", "version": API_VERSION }
    });
    if let (Some(obj), Some(extra)) = (
        response["subsonic-response"].as_object_mut(),
        extra.as_object(),
    ) {
        for (k, v) in extra {
            obj.insert(k.clone(), v.clone());
        }
    }
    response
}

/// Réponse `status: failed` avec code d'erreur Subsonic.
pub fn failed(code: i64, message: &str) -> Value {
    json!({
        "subsonic-response": {
            "status": "failed",
            "version": API_VERSION,
            "error": { "code": code, "message": message }
        }
    })
}
