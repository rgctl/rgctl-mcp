//! Parsing rgctl's JSON stdout.
//!
//! rgctl normally emits one document, but `status` with a missing snapshot emits
//! the status payload *and* an error envelope. Parse a stream of documents and
//! let callers decide which one wins.

use serde_json::Value;

pub fn parse_documents(bytes: &[u8]) -> Result<Vec<Value>, String> {
    if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Err("empty rgctl stdout".to_string());
    }
    let de = serde_json::Deserializer::from_slice(bytes);
    let mut docs = Vec::new();
    for value in de.into_iter::<Value>() {
        match value {
            Ok(value) => docs.push(value),
            Err(error) => {
                return Err(format!(
                    "invalid rgctl JSON at byte {}: {error}",
                    error.column()
                ));
            }
        }
    }
    if docs.is_empty() {
        return Err("no JSON documents in rgctl stdout".to_string());
    }
    Ok(docs)
}

pub fn error_document(docs: &[Value]) -> Option<&Value> {
    docs.iter()
        .find(|doc| doc.get("ok").and_then(Value::as_bool) == Some(false))
}

/// Pick the payload document. For the `status` double-document case, the first
/// document is authoritative and carries `status: "missing"`.
pub fn payload_document(docs: &[Value]) -> Option<&Value> {
    if docs.len() == 1 {
        return docs.first();
    }
    if docs
        .first()
        .and_then(|doc| doc.get("status"))
        .and_then(Value::as_str)
        == Some("missing")
    {
        return docs.first();
    }
    docs.iter()
        .rev()
        .find(|doc| doc.get("ok").and_then(Value::as_bool) != Some(false))
}

pub fn is_missing_status(docs: &[Value]) -> bool {
    docs.first()
        .and_then(|doc| doc.get("status"))
        .and_then(Value::as_str)
        == Some("missing")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_single_document() {
        let docs = parse_documents(br#"{"schema_version":2,"command":"find"}"#).unwrap();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0]["command"], "find");
    }

    #[test]
    fn parses_concatenated_status_documents() {
        let raw = br#"{"schema_version":3,"status":"missing","repo":"x"}
{"schema_version":1,"ok":false,"error_code":"ERROR","message":"graph snapshot missing"}"#;
        let docs = parse_documents(raw).unwrap();
        assert_eq!(docs.len(), 2);
        assert!(is_missing_status(&docs));
        assert!(error_document(&docs).is_some());
        assert_eq!(payload_document(&docs).unwrap()["status"], "missing");
    }

    #[test]
    fn tolerates_trailing_whitespace() {
        let docs = parse_documents(b"{\"ok\":true}\n\n  ").unwrap();
        assert_eq!(docs.len(), 1);
    }

    #[test]
    fn rejects_truncated_json() {
        let error = parse_documents(br#"{"schema_version":2"#).unwrap_err();
        assert!(error.contains("invalid rgctl JSON"));
    }
}
