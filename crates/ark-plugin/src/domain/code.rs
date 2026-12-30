//! The Code grant is exclusive. Its files are package resources, never
//! discovered from the user's skill directories or selected by a page.
use super::directory::DirectoryManifest;
use super::manifest::PluginKind;
use ark_common::{ArkError, Result};
use ark_contract::Capability;
use serde::{Deserialize, Serialize};

pub(crate) const PERMISSION: &str = "code.session";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeSection {
    pub skill: String,
    #[serde(deserialize_with = "object")]
    pub roles: CodeRoles,
    pub max_fixes: u32,
    pub run_directory: String,
}

// Deserializing a struct rather than a map also rejects duplicate role names.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeRoles {
    pub spec: String,
    pub context: String,
    pub design: String,
    pub implement: String,
    pub review: String,
    pub fix: String,
}

// Serde's derived structs also accept positional arrays. Require object
// syntax and pass the original map through so duplicate fields stay visible.
fn object<'de, D, T>(input: D) -> std::result::Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct Object<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Object<T> {
        type Value = T;

        fn expecting(&self, fmt: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            fmt.write_str("a code declaration object")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            fields: A,
        ) -> std::result::Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(fields))
        }
    }
    input.deserialize_map(Object(std::marker::PhantomData))
}

pub(crate) fn section<'de, D: serde::Deserializer<'de>>(
    input: D,
) -> std::result::Result<Option<CodeSection>, D::Error> {
    object(input).map(Some)
}

impl CodeRoles {
    pub(crate) fn entries(&self) -> [(&'static str, &str); 6] {
        [
            ("spec", &self.spec),
            ("context", &self.context),
            ("design", &self.design),
            ("implement", &self.implement),
            ("review", &self.review),
            ("fix", &self.fix),
        ]
    }
}

impl DirectoryManifest {
    pub(crate) fn validate_code(&self) -> Result<()> {
        let Some(code) = &self.code else {
            if self.permissions.iter().any(|p| p == PERMISSION) {
                return Err(ArkError::validation(
                    "code.session requires a code declaration",
                ));
            }
            return Ok(());
        };
        if self.permissions != [PERMISSION]
            || self.kind != PluginKind::UiPage
            || self.capabilities != [Capability::UiPage]
            || self.ui.pages.len() != 1
            || !self.ui.pages[0].route.starts_with("/apps/")
            || !self.ui.panels.is_empty()
            || self.agent.is_some()
            || self.hooks.is_some()
            || self.provision.is_some()
            || !self.tools.is_empty()
            || !self.mcp.expose.is_empty()
            || !self.mcp.consume.is_empty()
            || !self.http.allow.is_empty()
        {
            return Err(ArkError::validation(
                "code.session requires one exclusive application page",
            ));
        }
        code.validate()
    }
}

impl CodeSection {
    fn validate(&self) -> Result<()> {
        let slug = self
            .skill
            .strip_prefix("skills/")
            .and_then(|p| p.strip_suffix("/SKILL.md"));
        let Some(slug) = slug.filter(|s| valid_slug(s)) else {
            return Err(ArkError::validation("invalid package skill path"));
        };
        for (role, path) in self.roles.entries() {
            if path != format!("skills/{slug}/agents/{role}.md") {
                return Err(ArkError::validation(format!(
                    "invalid package path for role {role}"
                )));
            }
        }
        if self.max_fixes > 3 || !valid_runs(&self.run_directory) {
            return Err(ArkError::validation(
                "invalid code repair budget or run directory",
            ));
        }
        Ok(())
    }
}

fn valid_slug(name: &str) -> bool {
    name.len() <= 64
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
}

fn valid_runs(path: &str) -> bool {
    let Some(name) = path.strip_prefix('.').and_then(|p| p.strip_suffix("/runs")) else {
        return false;
    };
    valid_slug(name)
        && !["git", "ark", "env"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        && !matches!(
            name,
            "ssh"
                | "gnupg"
                | "aws"
                | "azure"
                | "kube"
                | "docker"
                | "config"
                | "local"
                | "cache"
                | "cargo"
                | "rustup"
                | "npm"
                | "svn"
                | "hg"
                | "idea"
                | "vscode"
                | "codex"
                | "claude"
                | "cursor"
                | "agents"
                | "worktrees"
        )
}
