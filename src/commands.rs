use crate::config::{LibraryManifest, LocalConfig, McpCatalog};
use crate::fs_util;
use crate::prompt::ConfirmPolicy;
use crate::render::Renderer;
use crate::repo::{self, EphemeralRepo};
use anyhow::{Context as _, Result, bail};
use clap::ValueEnum;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum OnExisting {
    /// Leave the repository untouched.
    #[default]
    Cancel,
    /// Adopt an existing repository without overwriting it.
    Keep,
}

pub struct Context {
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub config_dir: PathBuf,
    pub confirm: ConfirmPolicy,
}

impl Context {
    pub fn discover(confirm: ConfirmPolicy) -> Result<Self> {
        let home = fs_util::home()?;
        let cwd = std::env::current_dir().context("determining current working directory")?;
        Ok(Self {
            config_dir: home.join(".config/agentfiles"),
            home,
            cwd,
            confirm,
        })
    }

    pub fn config_path(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }

    pub fn state_path(&self) -> PathBuf {
        self.config_dir.join("state.json")
    }

    pub fn load(&self) -> Result<LocalConfig> {
        LocalConfig::load(&self.config_path()).with_context(|| {
            format!(
                "not set up yet — run `agentfiles setup` (looked for {})",
                self.config_path().display()
            )
        })
    }

    pub fn save(&self, config: &LocalConfig) -> Result<()> {
        config.save(&self.config_path())
    }

    pub fn renderer(&self) -> Renderer {
        Renderer::new(&self.home)
    }
}

pub fn setup(ctx: &Context, remote: Option<String>, on_existing: OnExisting) -> Result<()> {
    repo::gh(&["auth", "status"]).context("gh is not authenticated — run `gh auth login`")?;
    let login = repo::gh_login()?;

    let previous = LocalConfig::load(&ctx.config_path()).ok();
    let remote = remote
        .or_else(|| previous.as_ref().map(|cfg| cfg.remote.clone()))
        .unwrap_or_else(|| format!("{login}/.agentfiles"));
    let branch = previous
        .as_ref()
        .map(|cfg| cfg.branch.clone())
        .unwrap_or_else(|| "main".to_string());

    let exists = repo::repo_exists(&remote)?;
    if !exists {
        println!("creating private repository {remote}");
        repo::gh(&["repo", "create", &remote, "--private"])?;
    }

    setup_bind(ctx, &remote, &branch, exists, on_existing)
}

pub fn setup_bind(
    ctx: &Context,
    remote: &str,
    branch: &str,
    exists: bool,
    on_existing: OnExisting,
) -> Result<()> {
    let repo = EphemeralRepo::clone_shallow(remote, branch)?;
    let has_commits = repo.has_commits();
    let manifest_path = repo.dir.join("agentfiles.toml");

    if exists && has_commits && !manifest_path.exists() {
        match on_existing {
            OnExisting::Cancel => bail!(
                "{remote} exists and was not created by agentfiles; nothing changed.\n\
                 re-run with --on-existing keep to adopt it"
            ),
            OnExisting::Keep => println!("adopting {remote} as-is"),
        }
    } else if !has_commits {
        fs_util::write_atomic(
            &repo.dir.join("README.md"),
            format!("# {remote}\n\nAI agent library managed by `agentfiles`.\n").as_bytes(),
        )?;
        LibraryManifest::default().save(&manifest_path)?;
        McpCatalog::default().save(&repo.dir.join("mcps.toml"))?;
        fs_util::write_atomic(&repo.dir.join(".gitignore"), b".DS_Store\n")?;
        repo.commit_and_push(
            &["README.md", "agentfiles.toml", "mcps.toml", ".gitignore"],
            "init agentfiles library",
            repo::owner_from_slug(remote),
        )?;
    }

    let previous = LocalConfig::load(&ctx.config_path()).ok();
    let cfg = LocalConfig {
        remote: remote.to_string(),
        branch: branch.to_string(),
    };
    ctx.save(&cfg)?;
    if previous.as_ref().is_some_and(|prev| prev != &cfg) {
        fs_util::remove_path_if_exists(&ctx.state_path())?;
    }
    println!("configured {remote} (branch: {branch})");
    Ok(())
}
