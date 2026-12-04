use crate::fs_util;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

/// `~/.config/agentfiles/config.json` — the only persistent local file for agentfiles itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalConfig {
    pub remote: String,
    pub branch: String,
}

impl LocalConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self).context("serializing local config")?;
        fs_util::write_atomic(path, format!("{text}\n").as_bytes())
            .with_context(|| format!("writing {}", path.display()))
    }
}

/// `~/.config/agentfiles/state.json` — minimal local hash baseline for 3-way sync detection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skills: BTreeMap<String, String>,
}

impl SyncState {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn load_or_default(path: &Path) -> Result<Self> {
        if path.exists() {
            Self::load(path)
        } else {
            Ok(Self::default())
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self).context("serializing sync state")?;
        fs_util::write_atomic(path, format!("{text}\n").as_bytes())
            .with_context(|| format!("writing {}", path.display()))
    }
}

/// `agentfiles.toml` — repository manifest and skill provenance metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryManifest {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skills: BTreeMap<String, SkillRecord>,
}

fn default_version() -> u32 {
    1
}

impl Default for LibraryManifest {
    fn default() -> Self {
        Self {
            version: default_version(),
            skills: BTreeMap::new(),
        }
    }
}

impl LibraryManifest {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn load_or_default(path: &Path) -> Result<Self> {
        if path.exists() {
            Self::load(path)
        } else {
            Ok(Self::default())
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self).context("serializing library manifest")?;
        fs_util::write_atomic(path, text.as_bytes())
            .with_context(|| format!("writing {}", path.display()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "origin", rename_all = "lowercase")]
pub enum SkillRecord {
    Custom,
    External {
        source: String,
        source_type: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source_url: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        r#ref: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skill_path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skill_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        commit: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        computed_hash: Option<String>,
    },
}

/// `mcps.toml` — canonical MCP server catalog in the remote library.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpCatalog {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcps: BTreeMap<String, McpServer>,
}

impl McpCatalog {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn load_or_default(path: &Path) -> Result<Self> {
        if path.exists() {
            Self::load(path)
        } else {
            Ok(Self::default())
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self).context("serializing MCP catalog")?;
        fs_util::write_atomic(path, text.as_bytes())
            .with_context(|| format!("writing {}", path.display()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum McpServer {
    Stdio {
        command: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        env_vars: Vec<String>,
    },
    Remote {
        url: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        env_headers: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bearer_token_env_var: Option<String>,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_round_trip_is_deterministic() {
        let mut manifest = LibraryManifest::default();
        manifest
            .skills
            .insert("my-custom".into(), SkillRecord::Custom);
        manifest.skills.insert(
            "agent-desktop".into(),
            SkillRecord::External {
                source: "vercel-labs/agent-desktop".into(),
                source_type: "github".into(),
                source_url: Some("https://github.com/vercel-labs/agent-desktop.git".into()),
                r#ref: None,
                skill_path: Some("skills/agent-desktop/SKILL.md".into()),
                skill_name: None,
                commit: Some("abc123".into()),
                computed_hash: Some("deadbeef".into()),
            },
        );

        let a = toml::to_string_pretty(&manifest).unwrap();
        let b = toml::to_string_pretty(&manifest).unwrap();
        assert_eq!(a, b);
        let parsed: LibraryManifest = toml::from_str(&a).unwrap();
        assert_eq!(parsed, manifest);
    }

    #[test]
    fn mcp_catalog_round_trip_is_deterministic() {
        let mut catalog = McpCatalog::default();
        catalog.mcps.insert(
            "ddg_search".into(),
            McpServer::Stdio {
                command: "uvx".into(),
                args: vec!["ddg-mcp".into()],
                env: BTreeMap::new(),
                env_vars: vec!["PROXY_URL".into()],
            },
        );
        catalog.mcps.insert(
            "instabox-eupheme".into(),
            McpServer::Remote {
                url: "https://example.com/mcp".into(),
                headers: BTreeMap::new(),
                env_headers: BTreeMap::from([("X-API-Key".into(), "INSTABOX_API_KEY".into())]),
                bearer_token_env_var: Some("API_TOKEN".into()),
            },
        );

        let a = toml::to_string_pretty(&catalog).unwrap();
        let b = toml::to_string_pretty(&catalog).unwrap();
        assert_eq!(a, b);
        let parsed: McpCatalog = toml::from_str(&a).unwrap();
        assert_eq!(parsed, catalog);
    }

    #[test]
    fn local_config_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.json");
        let cfg = LocalConfig {
            remote: "alice/.agentfiles".into(),
            branch: "main".into(),
        };
        cfg.save(&path).unwrap();
        assert_eq!(LocalConfig::load(&path).unwrap(), cfg);
    }

    #[test]
    fn sync_state_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("state.json");
        assert_eq!(
            SyncState::load_or_default(&path).unwrap(),
            SyncState::default()
        );

        let mut state = SyncState::default();
        state.skills.insert("demo".into(), "abc123".into());
        state.save(&path).unwrap();
        assert_eq!(SyncState::load_or_default(&path).unwrap(), state);
    }
}
