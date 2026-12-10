//! Test doubles for tools: a retriever that returns what it was given and records what it was
//! asked, and a tool that does the same. Not `#[cfg(test)]`, for `ai::fake`'s reason: the other
//! streams' tests and the dev harness use them too.

use super::retrieval::{Hit, Query, Retriever};
use super::{CardItem, LocalTool, Policy, ToolOutput, ToolSpec};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

/// Returns the same hits for every query, and keeps the queries.
#[derive(Clone, Default)]
pub struct FakeRetriever {
    hits: Vec<Hit>,
    asked: Arc<Mutex<Vec<Query>>>,
}

impl FakeRetriever {
    pub fn new(hits: Vec<Hit>) -> Self {
        Self {
            hits,
            asked: Arc::default(),
        }
    }

    pub fn queries(&self) -> Vec<Query> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl Retriever for FakeRetriever {
    async fn retrieve(&self, query: &Query) -> Result<Vec<Hit>, String> {
        self.asked.lock().unwrap().push(query.clone());
        Ok(self.hits.iter().take(query.limit.max(1)).cloned().collect())
    }
}

/// A tool that answers every call with `data`, or fails with `error`, and keeps the inputs.
#[derive(Clone)]
pub struct FakeTool {
    name: String,
    description: String,
    policy: Policy,
    data: Value,
    error: Option<String>,
    refusal: Option<String>,
    /// A refusal only `preflight` gives — a check that must read something first.
    preflight_refusal: Option<String>,
    calls: Arc<Mutex<Vec<Value>>>,
}

impl FakeTool {
    pub fn auto(name: &str, description: &str) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            policy: Policy::Auto,
            data: json!({"ok": true}),
            error: None,
            refusal: None,
            preflight_refusal: None,
            calls: Arc::default(),
        }
    }

    pub fn ask_first(name: &str, description: &str) -> Self {
        Self {
            policy: Policy::AskFirst,
            ..Self::auto(name, description)
        }
    }

    pub fn returning(mut self, data: Value) -> Self {
        self.data = data;
        self
    }

    pub fn failing(mut self, error: &str) -> Self {
        self.error = Some(error.into());
        self
    }

    /// A tool whose every call fails its precondition (`LocalTool::check`) with `why`.
    pub fn refusing(mut self, why: &str) -> Self {
        self.refusal = Some(why.into());
        self
    }

    /// A tool refused by its `LocalTool::preflight` alone, as a note tool in a turn made from a clip
    /// kept on this Mac is (`ipc::commands::NotingTool`).
    pub fn refusing_in_preflight(mut self, why: &str) -> Self {
        self.preflight_refusal = Some(why.into());
        self
    }

    /// Every input this tool was run with — not merely asked about.
    pub fn runs(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl LocalTool for FakeTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.name.clone(),
            description: self.description.clone(),
            input_schema: json!({"type": "object", "properties": {"query": {"type": "string"}}}),
            policy: self.policy,
        }
    }

    fn describe(&self, input: &Value) -> String {
        format!("{} {}", self.name, input)
    }

    fn check(&self, _input: &Value) -> Option<String> {
        self.refusal.clone()
    }

    async fn preflight(&self, input: &Value) -> Option<String> {
        self.preflight_refusal.clone().or_else(|| self.check(input))
    }

    async fn run(&self, input: &Value) -> Result<ToolOutput, String> {
        self.calls.lock().unwrap().push(input.clone());
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        Ok(ToolOutput::new(self.data.clone(), format!("{} ran", self.name)).with_items(vec![CardItem {
            cite: Some(crate::links::clip("fake-1")),
            label: "fake".into(),
            detail: None,
        }]))
    }
}
