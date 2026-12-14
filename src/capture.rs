//! Policy for the HTTP recorder. The in-process Store is a trusted primitive.
use crate::model::{Effect, Event};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

pub fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:#".contains(&b))
}
fn sensitive(s: &str) -> bool {
    let field = s.to_ascii_lowercase().replace(['-', '_', ' '], "");
    [
        "password",
        "passphrase",
        "secret",
        "token",
        "cookie",
        "authorization",
        "apikey",
        "privatekey",
        "email",
        "phone",
        "address",
        "creditcard",
        "cardnumber",
        "ssn",
        "fullname",
        "customername",
        "username",
        "sessionid",
        "dob",
    ]
    .iter()
    .any(|k| field.contains(k))
}
fn scrub(v: &mut Value) {
    match v {
        Value::Array(items) => items.iter_mut().for_each(scrub),
        Value::Object(map) => {
            map.retain(|k, _| !k.contains('@'));
            for (key, value) in map {
                if sensitive(key) {
                    *value = json!("[redacted]");
                } else {
                    scrub(value)
                }
            }
        }
        Value::String(s)
            if s.contains('@')
                || s.to_ascii_lowercase().contains("bearer ")
                || s.contains("PRIVATE KEY")
                || s.to_ascii_lowercase().contains("password=") =>
        {
            *v = json!("[redacted]")
        }
        _ => (),
    }
}

pub fn prepare(event: &mut Event, services: &[String]) -> Result<()> {
    ensure!(
        services.contains(&event.service),
        "service is outside the capture allowlist"
    );
    ensure!(
        [
            &event.id,
            &event.run_id,
            &event.service,
            &event.kind,
            &event.trace_id,
            &event.span_id
        ]
        .iter()
        .all(|s| identifier(s))
            && event.parents.len() <= 64
            && event.parents.iter().all(|k| identifier(k))
            && event.vector.len() <= 128
            && event.vector.keys().all(|k| identifier(k)),
        "invalid recorder identifiers or clock dimensions"
    );
    ensure!(event.detail.is_object(), "event detail must be an object");
    if let Some(schema) = event.detail.get("schema_version") {
        ensure!(schema == 1, "unsupported capture schema");
    }
    if let Some(reads) = event.detail.get("reads") {
        ensure!(
            reads.as_array().is_some_and(|v| v.len() <= 32
                && v.iter().all(|item| item
                    .as_str()
                    .is_some_and(|k| k.len() <= 256 && k.contains('/')))),
            "invalid read set"
        );
    }
    if matches!(event.kind.as_str(), "file_write" | "file_delete") {
        ensure!(
            event.detail["file"]
                .as_str()
                .is_some_and(|s| identifier(s) && s != "." && s != ".."),
            "file observations require a workspace basename"
        );
    }
    // Variable names and effect keys can classify otherwise innocuous
    // sibling fields ("value", "before", source excerpts, etc.) as private.
    let private = event.detail["variable"].as_str().is_some_and(sensitive)
        || matches!(&event.effect,Some(Effect::Set{key,..}|Effect::Delete{key}) if sensitive(key));
    if private {
        event.detail = json!({"redacted":true});
        if let Some(Effect::Set { value, .. }) = &mut event.effect {
            *value = json!("[redacted]");
        }
    }
    scrub(&mut event.detail);
    if let Some(effect) = &mut event.effect {
        let key = match effect {
            Effect::Delete { key } | Effect::Set { key, .. } => key,
        };
        ensure!(
            key.len() <= 256 && key.split('/').all(identifier),
            "invalid effect key"
        );
        if sensitive(key) {
            if let Effect::Set { value, .. } = effect {
                *value = json!("[redacted]");
            }
        } else if let Effect::Set { value, .. } = effect {
            scrub(value);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_fields() {
        let mut v = json!({"nested":[{"access_token":"sensitive","user":"someone@example.org","key":"Bearer ABC","n":3}],"api-key":"no","card_number":1});
        scrub(&mut v);
        assert_eq!(
            v,
            json!({"nested":[{"access_token":"[redacted]","user":"[redacted]","key":"[redacted]","n":3}],"api-key":"[redacted]","card_number":"[redacted]"})
        );
    }
}
