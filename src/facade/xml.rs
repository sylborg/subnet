//! Réponses **XML**, le format par défaut de l'API Subsonic : les clients
//! historiques (application Subsonic officielle, DSub…) n'envoient pas
//! `f=json`. Les handlers produisent l'enveloppe JSON ; elle est traduite ici
//! selon les règles de la spec : scalaires en attributs, objets et tableaux en
//! éléments enfants, clé `value` en texte de l'élément.

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;
use serde_json::Value;

const NAMESPACE: &str = "http://subsonic.org/restapi";

/// Éléments dont la spec XML rend les scalaires en éléments enfants
/// (`<biography>…</biography>`) et non en attributs.
const SCALARS_AS_ELEMENTS: [&str; 1] = ["artistInfo2"];

/// Traduit la réponse en XML sauf si la requête demande `f=json` (ou `jsonp`).
/// Les corps qui ne sont pas une enveloppe Subsonic (flux, pochettes) passent
/// inchangés.
pub async fn negotiate_format(req: Request, next: Next) -> Response {
    let wants_json = req
        .uri()
        .query()
        .unwrap_or("")
        .split('&')
        .any(|p| p == "f=json" || p == "f=jsonp");
    let resp = next.run(req).await;
    let is_json = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.starts_with("application/json"));
    if wants_json || !is_json {
        return resp;
    }
    let (mut parts, body) = resp.into_parts();
    // Longueur inconnue ou fausse après traduction : recalculée par hyper.
    parts.headers.remove(header::CONTENT_LENGTH);
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        parts.status = axum::http::StatusCode::BAD_GATEWAY;
        return Response::from_parts(parts, Body::empty());
    };
    let Some(envelope) = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| v.get("subsonic-response").cloned())
    else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    parts.headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/xml; charset=utf-8"),
    );
    Response::from_parts(parts, Body::from(document(&envelope)))
}

fn document(envelope: &Value) -> String {
    let mut root = envelope.clone();
    if let Some(obj) = root.as_object_mut() {
        obj.insert("xmlns".into(), NAMESPACE.into());
    }
    let mut out = String::from(r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    element(&mut out, "subsonic-response", &root);
    out
}

fn element(out: &mut String, name: &str, value: &Value) {
    // Les clés viennent parfois de la réponse d'un membre : un nom invalide
    // casserait tout le document.
    if !is_name(name) {
        return;
    }
    out.push('<');
    out.push_str(name);
    let mut children = String::new();
    match value {
        Value::Object(map) => {
            for (key, v) in map {
                match v {
                    Value::Null => {}
                    Value::Array(items) => {
                        for item in items {
                            element(&mut children, key, item);
                        }
                    }
                    Value::Object(_) => element(&mut children, key, v),
                    _ if key == "value" => escape(&mut children, &text(v)),
                    _ if SCALARS_AS_ELEMENTS.contains(&name) => element(&mut children, key, v),
                    _ if is_name(key) => {
                        out.push(' ');
                        out.push_str(key);
                        out.push_str("=\"");
                        escape(out, &text(v));
                        out.push('"');
                    }
                    _ => {}
                }
            }
        }
        Value::Null => {}
        scalar => escape(&mut children, &text(scalar)),
    }
    if children.is_empty() {
        out.push_str("/>");
    } else {
        out.push('>');
        out.push_str(&children);
        out.push_str("</");
        out.push_str(name);
        out.push('>');
    }
}

fn text(v: &Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}

fn is_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Échappement commun texte / attribut ; les caractères interdits en XML 1.0
/// (tags audio abîmés) sont retirés.
fn escape(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\t' => out.push_str("&#9;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            c if c < ' ' || c == '\u{fffe}' || c == '\u{ffff}' => {}
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn render(envelope: Value) -> String {
        document(&envelope)
    }

    #[test]
    fn scalaires_en_attributs_objets_et_tableaux_en_elements() {
        let xml = render(json!({
            "status": "ok",
            "license": { "valid": true },
            "user": { "folder": [0] },
        }));
        assert_eq!(
            xml,
            r#"<?xml version="1.0" encoding="UTF-8"?><subsonic-response status="ok" xmlns="http://subsonic.org/restapi"><license valid="true"/><user><folder>0</folder></user></subsonic-response>"#
        );
    }

    #[test]
    fn value_devient_le_texte_de_l_element() {
        let xml = render(json!({ "lyrics": { "artist": "A", "value": "un\ndeux" } }));
        assert!(
            xml.contains(r#"<lyrics artist="A">un&#10;deux</lyrics>"#),
            "{xml}"
        );
    }

    #[test]
    fn artist_info_rend_ses_scalaires_en_elements() {
        let xml = render(json!({ "artistInfo2": { "biography": "bio" } }));
        assert!(
            xml.contains("<artistInfo2><biography>bio</biography></artistInfo2>"),
            "{xml}"
        );
    }

    #[test]
    fn caracteres_speciaux_echappes_et_noms_invalides_ignores() {
        let xml = render(json!({ "song": { "title": "<A & \"B\">\u{1}", "x y": 1 } }));
        assert!(
            xml.contains(r#"<song title="&lt;A &amp; &quot;B&quot;&gt;"/>"#),
            "{xml}"
        );
    }
}
