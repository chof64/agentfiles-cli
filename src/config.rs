use anyhow::{Context, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum, Default)]
#[serde(rename_all = "lowercase")]
pub enum Conflict {
    /// Leave the local file alone and write the incoming copy to `<path>.pulled`.
    #[default]
    Suffix,
    /// Back up the local file and replace it.
    Overwrite,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ItemOptions {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_conflict: Option<Conflict>,
}

impl ItemOptions {
    pub fn conflict(&self) -> Conflict {
        self.on_conflict.unwrap_or_default()
    }
}

/// `.dotfiles.toml` — the repository's single tool-managed file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoConfig {
    #[serde(default = "version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub items: BTreeMap<String, ItemOptions>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub links: BTreeMap<String, String>,
}

fn version() -> u32 {
    1
}

impl Default for RepoConfig {
    fn default() -> Self {
        Self {
            version: 1,
            items: BTreeMap::new(),
            links: BTreeMap::new(),
        }
    }
}

impl RepoConfig {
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
        let text = toml::to_string(self).context("serializing repository config")?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
    }
}

/// `~/.config/dotfiles/config.json` — this machine only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalConfig {
    pub remote: String,
    pub branch: String,
    pub cache: PathBuf,
    #[serde(default)]
    pub tracked: Vec<String>,
    #[serde(default)]
    pub items: BTreeMap<String, ItemOptions>,
}

impl LocalConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self).context("serializing local config")?;
        std::fs::write(path, format!("{text}\n"))
            .with_context(|| format!("writing {}", path.display()))
    }

    pub fn is_tracked(&self, path: &str) -> bool {
        self.tracked.iter().any(|item| item == path)
    }

    pub fn track(&mut self, path: &str) {
        if !self.is_tracked(path) {
            self.tracked.push(path.to_string());
            self.tracked.sort();
        }
    }

    pub fn untrack(&mut self, path: &str) {
        self.tracked.retain(|item| item != path);
        self.items.remove(path);
    }

    /// Local options win; otherwise inherit what upstream declares.
    pub fn options_for(&self, path: &str, upstream: &RepoConfig) -> ItemOptions {
        self.items
            .get(path)
            .or_else(|| upstream.items.get(path))
            .cloned()
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn items_serialize_with_quoted_dotted_keys_and_are_stable() {
        let mut config = RepoConfig::default();
        config
            .items
            .insert(".agents".into(), ItemOptions::default());
        config.items.insert(
            ".codex/config.toml".into(),
            ItemOptions {
                exclude: vec!["auth.json".into()],
                on_conflict: Some(Conflict::Overwrite),
            },
        );

        let first = toml::to_string(&config).unwrap();
        let second = toml::to_string(&config).unwrap();

        assert_eq!(first, second, "serialization must be deterministic");
        assert!(first.contains("[items.\".agents\"]"), "{first}");
        assert!(first.contains("[items.\".codex/config.toml\"]"), "{first}");
        assert!(first.contains("on_conflict = \"overwrite\""), "{first}");
    }

    #[test]
    fn empty_options_are_not_written() {
        let mut config = RepoConfig::default();
        config.items.insert(".warp".into(), ItemOptions::default());
        let text = toml::to_string(&config).unwrap();
        assert!(!text.contains("exclude"), "{text}");
        assert!(!text.contains("on_conflict"), "{text}");
    }

    #[test]
    fn local_options_win_over_upstream() {
        let mut local = LocalConfig {
            remote: "o/r".into(),
            branch: "main".into(),
            cache: PathBuf::from("/tmp/cache"),
            tracked: vec![".agents".into()],
            items: BTreeMap::new(),
        };
        let mut upstream = RepoConfig::default();
        upstream.items.insert(
            ".agents".into(),
            ItemOptions {
                exclude: vec!["upstream".into()],
                on_conflict: None,
            },
        );
        assert_eq!(
            local.options_for(".agents", &upstream).exclude,
            vec!["upstream".to_string()]
        );

        local.items.insert(
            ".agents".into(),
            ItemOptions {
                exclude: vec!["local".into()],
                on_conflict: None,
            },
        );
        assert_eq!(
            local.options_for(".agents", &upstream).exclude,
            vec!["local".to_string()]
        );
    }
}
