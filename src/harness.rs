use clap::ValueEnum;
use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum Harness {
    Antigravity,
    Claude,
    Codex,
    Gemini,
    Opencode,
}

impl Harness {
    pub const ALL: [Harness; 5] = [
        Harness::Antigravity,
        Harness::Claude,
        Harness::Codex,
        Harness::Gemini,
        Harness::Opencode,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Harness::Antigravity => "antigravity",
            Harness::Claude => "claude",
            Harness::Codex => "codex",
            Harness::Gemini => "gemini",
            Harness::Opencode => "opencode",
        }
    }

    pub fn standard_skills_dir(home: &Path) -> PathBuf {
        home.join(".agents/skills")
    }

    pub fn standard_instructions_path(home: &Path) -> PathBuf {
        home.join(".agents/AGENTS.md")
    }

    pub fn instructions_path(self, home: &Path) -> PathBuf {
        match self {
            Harness::Antigravity => home.join(".gemini/AGENTS.md"),
            Harness::Claude => home.join(".claude/CLAUDE.md"),
            Harness::Codex => home.join(".codex/AGENTS.md"),
            Harness::Gemini => home.join(".gemini/GEMINI.md"),
            Harness::Opencode => home.join(".config/opencode/AGENTS.md"),
        }
    }

    pub fn mcp_config_path(self, home: &Path) -> PathBuf {
        match self {
            Harness::Antigravity => home.join(".gemini/config/mcp_config.json"),
            Harness::Claude => home.join(".claude.json"),
            Harness::Codex => home.join(".codex/config.toml"),
            Harness::Gemini => home.join(".gemini/settings.json"),
            Harness::Opencode => home.join(".config/opencode/opencode.json"),
        }
    }
}

impl fmt::Display for Harness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum McpTarget {
    All,
    Antigravity,
    Claude,
    Codex,
    Gemini,
    Opencode,
}

pub fn resolve_mcp_targets(targets: &[McpTarget]) -> Vec<Harness> {
    let mut set = BTreeSet::new();
    for target in targets {
        match target {
            McpTarget::All => {
                for harness in Harness::ALL {
                    set.insert(harness);
                }
            }
            McpTarget::Antigravity => {
                set.insert(Harness::Antigravity);
            }
            McpTarget::Claude => {
                set.insert(Harness::Claude);
            }
            McpTarget::Codex => {
                set.insert(Harness::Codex);
            }
            McpTarget::Gemini => {
                set.insert(Harness::Gemini);
            }
            McpTarget::Opencode => {
                set.insert(Harness::Opencode);
            }
        }
    }
    set.into_iter().collect()
}

/// Phase 2 offline translation targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum ApplyHarness {
    Antigravity,
    Opencode,
}

impl ApplyHarness {
    pub const ALL: [ApplyHarness; 2] = [ApplyHarness::Antigravity, ApplyHarness::Opencode];

    pub fn as_str(self) -> &'static str {
        match self {
            ApplyHarness::Antigravity => "antigravity",
            ApplyHarness::Opencode => "opencode",
        }
    }

    pub fn from_name(raw: &str) -> Option<Self> {
        match raw.to_ascii_lowercase().as_str() {
            "antigravity" => Some(Self::Antigravity),
            "opencode" => Some(Self::Opencode),
            _ => None,
        }
    }

    pub fn instructions_path(self, home: &Path) -> PathBuf {
        match self {
            ApplyHarness::Antigravity => Harness::Antigravity.instructions_path(home),
            ApplyHarness::Opencode => Harness::Opencode.instructions_path(home),
        }
    }

    pub fn instructions_override_rel(self) -> &'static str {
        match self {
            ApplyHarness::Antigravity => "overrides/antigravity/AGENTS.md",
            ApplyHarness::Opencode => "overrides/opencode/AGENTS.md",
        }
    }

    pub fn instructions_override_path(self, home: &Path) -> PathBuf {
        home.join(".agents").join(self.instructions_override_rel())
    }
}

impl fmt::Display for ApplyHarness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn resolve_apply_harnesses(targets: &[ApplyHarness]) -> Vec<ApplyHarness> {
    if targets.is_empty() {
        return ApplyHarness::ALL.to_vec();
    }
    let set: BTreeSet<ApplyHarness> = targets.iter().copied().collect();
    set.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_standard_harness_paths(harness: Harness, mcp_rel: &str, instructions_rel: &str) {
        let home = Path::new("/tmp/test-home");
        assert_eq!(harness.mcp_config_path(home), home.join(mcp_rel));
        assert_eq!(
            Harness::standard_skills_dir(home),
            home.join(".agents/skills")
        );
        assert_eq!(harness.instructions_path(home), home.join(instructions_rel));
    }

    #[test]
    fn antigravity_paths_match_validated_locations() {
        assert_standard_harness_paths(
            Harness::Antigravity,
            ".gemini/config/mcp_config.json",
            ".gemini/AGENTS.md",
        );
    }

    #[test]
    fn opencode_paths_match_validated_locations() {
        assert_standard_harness_paths(
            Harness::Opencode,
            ".config/opencode/opencode.json",
            ".config/opencode/AGENTS.md",
        );
    }

    #[test]
    fn apply_harness_paths_and_resolution_match_phase2_spec() {
        let home = Path::new("/tmp/test-home");
        assert_eq!(
            ApplyHarness::Antigravity.instructions_path(home),
            home.join(".gemini/AGENTS.md")
        );
        assert_eq!(
            ApplyHarness::Opencode.instructions_path(home),
            home.join(".config/opencode/AGENTS.md")
        );
        assert_eq!(
            ApplyHarness::Antigravity.instructions_override_rel(),
            "overrides/antigravity/AGENTS.md"
        );
        assert_eq!(
            ApplyHarness::Opencode.instructions_override_rel(),
            "overrides/opencode/AGENTS.md"
        );
        assert_eq!(
            ApplyHarness::Antigravity.instructions_override_path(home),
            home.join(".agents/overrides/antigravity/AGENTS.md")
        );
        assert_eq!(
            ApplyHarness::Opencode.instructions_override_path(home),
            home.join(".agents/overrides/opencode/AGENTS.md")
        );

        assert_eq!(
            ApplyHarness::from_name("antigravity"),
            Some(ApplyHarness::Antigravity)
        );
        assert_eq!(
            ApplyHarness::from_name("OpenCode"),
            Some(ApplyHarness::Opencode)
        );
        assert_eq!(ApplyHarness::from_name("codex"), None);

        assert_eq!(
            resolve_apply_harnesses(&[]),
            vec![ApplyHarness::Antigravity, ApplyHarness::Opencode]
        );
        assert_eq!(
            resolve_apply_harnesses(&[
                ApplyHarness::Opencode,
                ApplyHarness::Antigravity,
                ApplyHarness::Opencode
            ]),
            vec![ApplyHarness::Antigravity, ApplyHarness::Opencode]
        );
        assert_eq!(
            resolve_apply_harnesses(&[ApplyHarness::Opencode]),
            vec![ApplyHarness::Opencode]
        );
    }
}
