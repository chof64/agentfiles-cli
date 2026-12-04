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

    pub const STANDARD_SKILLS: [Harness; 4] = [
        Harness::Antigravity,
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

    pub fn uses_standard_skills(self) -> bool {
        !matches!(self, Harness::Claude)
    }

    pub fn standard_skills_dir(home: &Path) -> PathBuf {
        home.join(".agents/skills")
    }

    pub fn custom_skills_dir(self, home: &Path) -> PathBuf {
        match self {
            Harness::Antigravity => home.join(".gemini/config/skills"),
            Harness::Claude => home.join(".claude/skills"),
            Harness::Codex => home.join(".codex/skills"),
            Harness::Gemini => home.join(".gemini/skills"),
            Harness::Opencode => home.join(".config/opencode/skills"),
        }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Target {
    Standard,
    All,
    Antigravity,
    Claude,
    Codex,
    Gemini,
    Opencode,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_standard_harness_paths(
        harness: Harness,
        mcp_rel: &str,
        custom_skills_rel: &str,
        instructions_rel: &str,
    ) {
        let home = Path::new("/tmp/test-home");
        assert_eq!(harness.mcp_config_path(home), home.join(mcp_rel));
        assert!(harness.uses_standard_skills());
        assert_eq!(
            Harness::standard_skills_dir(home),
            home.join(".agents/skills")
        );
        assert_eq!(
            harness.custom_skills_dir(home),
            home.join(custom_skills_rel)
        );
        assert_eq!(harness.instructions_path(home), home.join(instructions_rel));
    }

    #[test]
    fn antigravity_paths_match_validated_locations() {
        assert_standard_harness_paths(
            Harness::Antigravity,
            ".gemini/config/mcp_config.json",
            ".gemini/config/skills",
            ".gemini/AGENTS.md",
        );
    }

    #[test]
    fn opencode_paths_match_validated_locations() {
        assert_standard_harness_paths(
            Harness::Opencode,
            ".config/opencode/opencode.json",
            ".config/opencode/skills",
            ".config/opencode/AGENTS.md",
        );
    }
}
