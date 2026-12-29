//! References are random, scoped to a view and collected only from actual
//! search results or downloaded hyperlinks. The model never supplies URLs.
use super::{consume, Active, Session};
use ark_common::{ArkError, Result, RunId};
use ark_contract::{PluginAppContent, PluginAppReadRequest, PluginAppSource};
use ark_ports::PluginHostService;
use reqwest::Url;
use std::collections::HashSet;

const MAX_REFERENCES: usize = 512;

impl Active {
    pub(super) fn issue(&mut self, raw: &str, title: &str) -> Option<PluginAppSource> {
        let url = parse(raw)?;
        let host = url.host_str()?.to_string();
        if self.sources.len() >= MAX_REFERENCES {
            return None;
        }
        let source_ref = RunId::new();
        self.sources.insert(source_ref, url.to_string());
        let title = title.split(['?', '#']).next().unwrap_or_default();
        let title = title
            .chars()
            .filter(|c| !c.is_control())
            .take(160)
            .collect();
        Some(PluginAppSource {
            source_ref,
            title,
            host,
        })
    }

    pub(super) fn resolve(&mut self, input: PluginAppReadRequest) -> Result<String> {
        let url = match (input.source_ref, input.url) {
            (Some(key), None) => self.sources.get(&key).cloned(),
            (None, Some(url)) => parse(&url).map(String::from),
            _ => None,
        }
        .ok_or_else(|| ArkError::validation("unknown or invalid source"))?;
        consume(&mut self.reads, 40)?;
        Ok(url)
    }
}

impl Session {
    pub(crate) async fn read(
        &self,
        host: &dyn PluginHostService,
        input: PluginAppReadRequest,
    ) -> Result<PluginAppContent> {
        self.require("network.readPublicSources")?;
        let (url, reads) = {
            let mut active = self.active.lock().unwrap_or_else(|p| p.into_inner());
            (active.resolve(input)?, active.read_cancel.clone())
        };
        let response = tokio::select! {
            biased;
            _ = self.ended() => return Err(ArkError::not_found("application inactive").with_detail("app_inactive")),
            _ = reads.cancelled() => return Err(ArkError::conflict("source read cancelled")),
            data = host.read_public_source(&self.page.plugin_id, &url) => data?,
        };
        self.require("network.readPublicSources")?;
        let content = response.content;
        let urls = hyperlinks(&response.final_url, &content);
        let mut active = self.active.lock().unwrap_or_else(|p| p.into_inner());
        if reads.is_cancelled() || !self.live() {
            return Err(ArkError::conflict("source belongs to a previous task"));
        }
        let links = urls
            .into_iter()
            .filter_map(|link| active.issue(link.as_str(), link.path()))
            .collect();
        Ok(PluginAppContent { content, links })
    }
}

fn parse(raw: &str) -> Option<Url> {
    if raw.len() > 4096 || raw.contains(['\r', '\n', '\0']) {
        return None;
    }
    let mut url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || !url.has_host()
    {
        return None;
    }
    url.set_fragment(None);
    Some(url)
}

// Publishers often render literal links in code samples rather than anchors.
// Never synthesize a URL from a repository name or run any source scripts.
pub(super) fn hyperlinks(raw: &str, body: &str) -> Vec<Url> {
    let Some(base) = parse(raw) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut links = Vec::new();
    let mut anchors = Vec::new();
    for part in body.split('<').skip(1).take(20_000) {
        let Some((tag, text)) = part.split_once('>') else {
            continue;
        };
        let name = tag.split_ascii_whitespace().next().unwrap_or("");
        if matches!(
            name,
            "code" | "pre" | "p" | "textarea" | "a" | "span" | "li"
        ) {
            for (offset, _) in text.match_indices("https://").take(64) {
                let value = text[offset..]
                    .split(|c: char| {
                        c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '\x60' | '\\')
                    })
                    .next()
                    .unwrap_or("");
                if value.len() <= 1024 && links.len() < 28 {
                    if let Some(url) = parse(value) {
                        if url != base && url.query().is_none() && seen.insert(url.clone()) {
                            links.push(url);
                        }
                    }
                }
            }
        }
        if matches!(name, "a" | "A") && anchors.len() < 384 {
            if let Some(href) = attribute(tag, "href=") {
                anchors.push(href);
            }
        }
    }
    // Keep navigational links from consuming the whole view's reference budget.
    anchors.sort_by_key(|s| !s.starts_with("https://"));
    for value in anchors {
        if links.len() >= 36 {
            break;
        }
        if let Ok(dest) = base.join(&value.replace("&amp;", "&")) {
            if let Some(url) = parse(dest.as_str()) {
                if url != base && seen.insert(url.clone()) {
                    links.push(url);
                }
            }
        }
    }
    links
}

fn attribute<'a>(tag: &'a str, key: &str) -> Option<&'a str> {
    let (_, attr) = tag.split_once(key)?;
    let quote @ ('"' | '\'') = attr.chars().next()? else {
        return None;
    };
    let (value, _) = attr[1..].split_once(quote)?;
    (value.len() <= 1024 && !value.starts_with('#')).then_some(value)
}
