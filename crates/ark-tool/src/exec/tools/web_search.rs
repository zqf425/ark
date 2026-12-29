//! Host-only search adapter. Never published to the global Code tool table.
//! A search grant permits queries to fixed backends, never fetching result links.

use super::web_fetch::{decode_entities, ensure_public_host, extract_text};
use crate::{decide_approval, Verdict};
use ark_common::Result;
use ark_contract::ApprovalSettings;
use ark_ports::{HttpCapability, OutboundRequest, Tool, ToolArgs, ToolContext, ToolOutput};
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;
use url::Url;

const LIMIT: usize = 12;
const BODY_LIMIT: usize = 512 * 1024;
const HTML: &str = "https://html.duckduckgo.com/html/";
const RSS: &str = "https://www.bing.com/search?format=rss";

pub struct PluginWebSearch {
    http: Arc<dyn HttpCapability>,
    dedicated: Option<Weak<dyn Tool>>,
    approvals: ApprovalSettings,
}

impl PluginWebSearch {
    /// Bind an Arc<dyn HttpCapability>, optional dedicated MCP Weak<dyn Tool>
    /// and per-run ApprovalSettings. Returns an isolated PluginWebSearch.
    pub fn new(
        http: Arc<dyn HttpCapability>,
        dedicated: Option<Weak<dyn Tool>>,
        approvals: ApprovalSettings,
    ) -> Self {
        Self {
            http,
            dedicated,
            approvals,
        }
    }

    async fn public_query(&self, endpoint: &str, query: &str) -> Option<Vec<Value>> {
        let mut url = Url::parse(endpoint).ok()?;
        url.query_pairs_mut().append_pair("q", query);
        ensure_public_host(url.host_str()?).await.ok()?;
        let request = OutboundRequest {
            method: "GET".into(),
            url: url.to_string(),
            follow_redirects: Some(false),
            ..Default::default()
        };
        let response = self.http.request("ark.builtin.web", request).await.ok()?;
        if response.status != 200 || response.body.len() > BODY_LIMIT {
            return None;
        }
        Some(if endpoint == HTML {
            html_results(&response.body)
        } else {
            rss_results(&response.body)
        })
    }

    async fn lookup(&self, ctx: &ToolContext, args: ToolArgs, query: &str) -> Vec<Value> {
        if let Some(binding) = &self.dedicated {
            let Some(tool) = binding.upgrade() else {
                return Vec::new();
            };
            if decide_approval(&self.approvals, tool.name(), &args) == Verdict::Deny {
                return Vec::new();
            }
            let call = tool.execute(ctx, args);
            let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(20), call).await else {
                return Vec::new();
            };
            if !output.ok || output.content.len() > BODY_LIMIT {
                return Vec::new();
            }
            return mcp_results(&output.content);
        }
        for endpoint in [HTML, RSS] {
            let attempt = self.public_query(endpoint, query);
            if let Ok(Some(found)) = tokio::time::timeout(Duration::from_secs(10), attempt).await {
                if !found.is_empty() {
                    return found;
                }
            }
        }
        Vec::new()
    }
}

#[async_trait::async_trait]
impl Tool for PluginWebSearch {
    fn name(&self) -> &str {
        "web_search"
    }

    fn schema(&self) -> &Value {
        static SCHEMA: OnceLock<Value> = OnceLock::new();
        SCHEMA.get_or_init(|| {
            json!({
                "type":"object", "additionalProperties":false, "required":["query"],
                "properties":{"query":{"type":"string", "maxLength":256}}
            })
        })
    }

    async fn execute(&self, ctx: &ToolContext, args: ToolArgs) -> Result<ToolOutput> {
        let query = args.get_str("query").unwrap_or_default().trim();
        if query.is_empty()
            || query.chars().count() > 256
            || query.chars().any(char::is_control)
            || !args.0.as_object().is_some_and(|fields| fields.len() == 1)
        {
            return Ok(ToolOutput::err("expected only a short search query"));
        }
        let normalized = ToolArgs(json!({"query":query}));
        if decide_approval(&self.approvals, self.name(), &normalized) == Verdict::Deny {
            return Ok(ToolOutput::err("search denied by approval policy"));
        }
        let found = self.lookup(ctx, normalized, query).await;
        if found.is_empty() {
            return Ok(ToolOutput::err("search returned no usable public sources"));
        }
        Ok(ToolOutput::ok(Value::Array(found).to_string()))
    }
}

fn mcp_results(body: &str) -> Vec<Value> {
    let Ok(data) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(items) = data.get("results").unwrap_or(&data).as_array() else {
        return Vec::new();
    };
    unique(items.iter().filter_map(|item| {
        candidate(
            item.get("url")?.as_str()?,
            item.get("title").and_then(Value::as_str).unwrap_or(""),
        )
    }))
}

fn html_results(body: &str) -> Vec<Value> {
    unique(body.split("<a ").skip(1).filter_map(|anchor| {
        let (attrs, text) = anchor.split_once('>')?;
        if !attrs.contains("class=\"result__a\"") {
            return None;
        }
        let href = decode_entities(attrs.split_once("href=\"")?.1.split_once('"')?.0);
        let title = text.split_once("</a>")?.0;
        if href.starts_with("//duckduckgo.com/l/?")
            || href.starts_with("https://duckduckgo.com/l/?")
        {
            let encoded = href.split_once('?')?.1;
            let (_, target) =
                url::form_urlencoded::parse(encoded.as_bytes()).find(|(k, _)| k == "uddg")?;
            return candidate(&target, title);
        }
        candidate(&href, title)
    }))
}

fn rss_results(body: &str) -> Vec<Value> {
    unique(body.split("<item>").skip(1).filter_map(|item| {
        let item = item.split_once("</item>")?.0;
        let title = item.split_once("<title>")?.1.split_once("</title>")?.0;
        let url = item.split_once("<link>")?.1.split_once("</link>")?.0;
        candidate(&decode_entities(url), title)
    }))
}

fn unique(rows: impl Iterator<Item = Value>) -> Vec<Value> {
    let mut seen = std::collections::BTreeSet::new();
    rows.filter(|item| seen.insert(item["url"].as_str().unwrap_or_default().to_string()))
        .take(LIMIT)
        .collect()
}

// Reject authenticated links instead of stripping credentials and inventing a
// different URL. The downloader still checks actual DNS and redirect targets.
fn candidate(target: &str, title: &str) -> Option<Value> {
    if target.len() > 1024 || title.len() > 2048 {
        return None;
    }
    let mut url = Url::parse(target).ok()?;
    url.set_fragment(None);
    let host = url.domain()?;
    if url.scheme() != "https"
        || !host.contains('.')
        || host.ends_with(".local")
        || host.ends_with(".localhost")
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.path().split('/').any(secret_like)
    {
        return None;
    }
    let text = extract_text(title);
    let title = if text.is_empty()
        || text.contains("://")
        || text.contains('@')
        || text.split_whitespace().any(secret_like)
    {
        host.to_string()
    } else {
        text.chars()
            .filter(|ch| !ch.is_control())
            .take(160)
            .collect()
    };
    Some(json!({"title":title, "url":url.as_str()}))
}

fn secret_like(value: &str) -> bool {
    (value.len() >= 24
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && value.bytes().any(|b| b.is_ascii_digit()))
        || value.contains('=')
}

#[cfg(test)]
mod tests;
