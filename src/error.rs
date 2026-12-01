//! Structured, caller-visible tool errors.

use rmcp::model::CallToolResult;
use serde_json::{Value, json};

#[derive(Debug, Clone)]
struct ToolErrorInner {
    code: String,
    message: String,
    repo: Option<String>,
    candidates: Vec<String>,
    recovery: Value,
}

/// Boxed error payload so `Result<_, ToolError>` stays pointer-sized.
#[derive(Debug, Clone)]
pub struct ToolError(Box<ToolErrorInner>);

impl ToolError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self(Box::new(ToolErrorInner {
            code: code.into(),
            message: message.into(),
            repo: None,
            candidates: Vec::new(),
            recovery: Value::Null,
        }))
    }

    pub fn code(&self) -> &str {
        &self.0.code
    }

    pub fn message(&self) -> &str {
        &self.0.message
    }

    pub fn repo(mut self, repo: impl Into<String>) -> Self {
        self.0.repo = Some(repo.into());
        self
    }

    pub fn candidates(mut self, candidates: Vec<String>) -> Self {
        self.0.candidates = candidates;
        self
    }

    pub fn recovery(mut self, recovery: Value) -> Self {
        self.0.recovery = recovery;
        self
    }

    pub fn into_result(self) -> CallToolResult {
        let inner = *self.0;
        let mut payload = json!({
            "ok": false,
            "error_code": inner.code,
            "message": inner.message,
        });
        if let Some(repo) = inner.repo {
            payload["repo"] = Value::String(repo);
        }
        if !inner.candidates.is_empty() {
            payload["candidates"] = json!(inner.candidates);
        }
        if !inner.recovery.is_null() {
            payload["recovery"] = inner.recovery;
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
