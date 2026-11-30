//! Structured, caller-visible tool errors.

use rmcp::model::CallToolResult;
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct ToolError {
    pub code: String,
    pub message: String,
    pub repo: Option<String>,
    pub candidates: Vec<String>,
    pub recovery: Value,
}

impl ToolError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            repo: None,
            candidates: Vec::new(),
            recovery: Value::Null,
        }
    }

    pub fn repo(mut self, repo: impl Into<String>) -> Self {
        self.repo = Some(repo.into());
        self
    }

    pub fn candidates(mut self, candidates: Vec<String>) -> Self {
        self.candidates = candidates;
        self
    }

    pub fn recovery(mut self, recovery: Value) -> Self {
        self.recovery = recovery;
        self
    }

    pub fn into_result(self) -> CallToolResult {
        let mut payload = json!({
            "ok": false,
            "error_code": self.code,
            "message": self.message,
        });
        if let Some(repo) = self.repo {
            payload["repo"] = Value::String(repo);
        }
        if !self.candidates.is_empty() {
            payload["candidates"] = json!(self.candidates);
        }
        if !self.recovery.is_null() {
            payload["recovery"] = self.recovery;
        }
        CallToolResult::structured_error(payload)
    }
}

pub fn recovery_tool(tool: &str, args: Value, cli: Option<String>) -> Value {
    let mut value = json!({ "tool": tool, "args": args });
    if let Some(cli) = cli {
        value["cli"] = Value::String(cli);
    }
    value
}
