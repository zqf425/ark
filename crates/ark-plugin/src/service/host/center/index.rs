//! The publishing format is separate from the UI projection. A repository
//! can never supply the local installation status, compatibility or origin.
use super::{invalid, PluginCenterEntry, Result, Version};
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    schema_version: u32,
    revision: String,
    plugins: Vec<Listing>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listing {
    id: String,
    name: String,
    version: String,
    author: String,
    description: String,
    category: String,
    min_ark_version: String,
    tags: Vec<String>,
    directory: String,
    readme: String,
    icon: Option<String>,
    changelog: Option<String>,
    screenshots: Vec<String>,
    package: String,
    sha256: String,
    permissions: Vec<String>,
}

fn slug(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn text(s: &str, limit: usize) -> bool {
    !s.is_empty()
        && s.trim() == s
        && s.chars().count() <= limit
        && !s.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn screenshot(name: &str) -> bool {
    name.strip_prefix("screenshots/")
        .and_then(|s| s.strip_suffix(".png"))
        .is_some_and(slug)
}

impl Listing {
    fn validate(&self) -> Result<()> {
        crate::domain::validate_plugin_id(&self.id).map_err(|_| invalid())?;
        for value in [&self.version, &self.min_ark_version] {
            if !text(value, 64)
                || Version::parse(value).map_err(|_| invalid())?.to_string() != *value
            {
                return Err(invalid());
            }
        }
        if !self.directory.strip_prefix("plugins/").is_some_and(slug)
            || self.package != "package.zip"
            || self.readme != "README.md"
            || self.icon.as_deref().is_some_and(|v| v != "icon.png")
            || self
                .changelog
                .as_deref()
                .is_some_and(|v| v != "CHANGELOG.md")
            || self.screenshots.len() > 8
            || !self.screenshots.iter().all(|s| screenshot(s))
            || self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            || !text(&self.name, 80)
            || !text(&self.description, 256)
            || !text(&self.category, 32)
            || !text(&self.author, 80)
            || self.tags.len() > 12
            || !self.tags.iter().all(|v| text(v, 32))
            || self.permissions.len() > 32
            || !self.permissions.iter().all(|v| text(v, 64))
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn entry(self) -> PluginCenterEntry {
        PluginCenterEntry {
            id: self.id,
            name: self.name,
            author: self.author,
            version: self.version,
            description: self.description,
            category: self.category,
            tags: self.tags,
            min_ark_version: self.min_ark_version,
            directory: self.directory,
            permissions: self.permissions,
            icon: self.icon,
            screenshots: self.screenshots,
            sha256: self.sha256,
            has_changelog: self.changelog.is_some(),
            installed_version: None,
            disabled: false,
            compatible: false,
            update_available: false,
        }
    }
}

pub(super) fn parse(data: &str) -> Result<(String, Vec<PluginCenterEntry>)> {
    let index: Index = serde_json::from_str(data).map_err(|_| invalid())?;
    if index.schema_version != 1
        || !super::valid_revision(&index.revision)
        || index.plugins.len() > 1000
    {
        return Err(invalid());
    }
    let mut ids = HashSet::new();
    let mut directories = HashSet::new();
    let entries = index
        .plugins
        .into_iter()
        .map(|listing| {
            listing.validate()?;
            if !ids.insert(listing.id.clone()) || !directories.insert(listing.directory.clone()) {
                return Err(invalid());
            }
            Ok(listing.entry())
        })
        .collect::<Result<_>>()?;
    Ok((index.revision, entries))
}
