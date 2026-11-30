//! Uniform tool response envelope.
//!
//! The rgctl payload is passed through verbatim under `data`. The envelope adds
//! repo identity, rgctl/schema metadata, optional freshness, and warnings.

use schemars::JsonSchema;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Serialize, JsonSchema)]
pub struct Envelope {
    pub repo: String,
    pub path: String,
    pub rgctl: RgctlInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub index: Option<IndexInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vuln: Option<VulnInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    pub data: Value,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct RgctlInfo {
    pub version: String,
    pub command: String,
    /// rgctl uses both numeric and string schema versions. Normalized to a string.
    pub schema_version: String,
    pub duration_ms: u64,
}

#[derive(Debug, Serialize, JsonSchema, Clone)]
pub struct IndexInfo {
    pub checked_at: String,
    pub current: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dirty_files: Option<u64>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct VulnInfo {
    pub op: String,
    /// `cache:<path>`, `network`, or `none`.
    pub osv_source: String,
    pub offline: bool,
    pub network_used: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub report_age_hours: Option<u64>,
}

pub fn normalize_schema_version(value: Option<&Value>) -> String {
    match value {
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => "unknown".to_string(),
    }
}
