use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn run(program: &str, args: &[&str], cwd: Option<&Path>) -> Result<String> {
    let mut command = Command::new(program);
    command.args(args);
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    let output = command
        .output()
        .with_context(|| format!("running `{program}` — is it installed?"))?;
    if !output.status.success() {
        bail!(
            "`{program} {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

pub fn gh(args: &[&str]) -> Result<String> {
    run("gh", args, None)
}

pub fn repo_exists(slug: &str) -> Result<bool> {
    let output = Command::new("gh")
        .args(["repo", "view", slug, "--json", "name"])
        .output()
        .context("running `gh`")?;
    Ok(output.status.success())
}

pub fn hostname() -> String {
    run("hostname", &[], None)
        .map(|out| out.trim().to_string())
        .unwrap_or_else(|_| "unknown".to_string())
}

fn remote_url(slug: &str) -> String {
    if slug.contains("://") || slug.starts_with('/') {
        slug.to_string()
    } else {
        format!("https://github.com/{slug}.git")
    }
}

/// The disposable cache clone. `$HOME` is the only source of truth.
pub struct Repo {
    pub dir: PathBuf,
    pub branch: String,
}

impl Repo {
    pub fn open(dir: &Path, branch: &str) -> Self {
        Self {
            dir: dir.to_path_buf(),
            branch: branch.to_string(),
        }
    }

    pub fn ensure(slug: &str, dir: &Path, branch: &str) -> Result<Self> {
        let repo = Self::ensure_fetched(slug, dir, branch)?;
        repo.fast_forward()?;
        Ok(repo)
    }

    pub fn ensure_fetched(slug: &str, dir: &Path, branch: &str) -> Result<Self> {
        let url = remote_url(slug);
        if dir.join(".git").exists() {
            let repo = Self::open(dir, branch);
            let current = repo
                .git(&["remote", "get-url", "origin"])
                .map(|out| out.trim().to_string())
                .unwrap_or_default();
            if current == url {
                repo.fetch()?;
                return Ok(repo);
            }
        }

        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
        let dir_string = dir.to_string_lossy().to_string();
        run("git", &["clone", "--quiet", &url, &dir_string], None)?;

        let repo = Self::open(dir, branch);
        if !repo.has_commits() {
            repo.git_ok(&["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")])?;
        }
        Ok(repo)
    }

    pub fn git(&self, args: &[&str]) -> Result<String> {
        run("git", args, Some(&self.dir))
    }

    pub fn git_ok(&self, args: &[&str]) -> Result<()> {
        self.git(args).map(|_| ())
    }

    pub fn try_git(&self, args: &[&str]) -> bool {
        Command::new("git")
            .args(args)
            .current_dir(&self.dir)
            .output()
            .map(|output| output.status.success())
            .unwrap_or(false)
    }

    pub fn has_commits(&self) -> bool {
        self.try_git(&["rev-parse", "--verify", "--quiet", "HEAD"])
    }

    pub fn head(&self) -> Result<String> {
        Ok(self.git(&["rev-parse", "HEAD"])?.trim().to_string())
    }

    pub fn fetch(&self) -> Result<()> {
        self.git_ok(&["fetch", "--quiet", "origin"])
    }

    pub fn remote_head(&self) -> Option<String> {
        let spec = format!("origin/{}", self.branch);
        self.git(&["rev-parse", "--verify", "--quiet", &spec])
            .ok()
            .map(|out| out.trim().to_string())
    }

    pub fn fast_forward(&self) -> Result<()> {
        let Some(remote) = self.remote_head() else {
            return Ok(());
        };
        if !self.has_commits() {
            self.git_ok(&["reset", "--hard", "--quiet", &remote])?;
            return Ok(());
        }
        self.git_ok(&["merge", "--ff-only", "--quiet", &remote])
    }

    pub fn reset_to(&self, rev: &str) -> Result<()> {
        self.git_ok(&["reset", "--hard", "--quiet", rev])?;
        self.git_ok(&["clean", "-fdq"])
    }

    pub fn reset_or_clean(&self, start_head: Option<&str>) {
        match start_head {
            Some(rev) => {
                let _ = self.reset_to(rev);
            }
            None => {
                let _ = self.git_ok(&["update-ref", "-d", &format!("refs/heads/{}", self.branch)]);
                let _ = self.git_ok(&["read-tree", "--empty"]);
                let _ = self.git_ok(&["clean", "-fdq"]);
            }
        }
    }

    pub fn changed_files(&self, from: &str, to: &str) -> Result<Vec<String>> {
        let out = self.git(&["diff", "--name-only", from, to])?;
        Ok(out
            .lines()
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect())
    }

    pub fn commit_if_staged(&self, message: &str) -> Result<bool> {
        if self.try_git(&["diff", "--cached", "--quiet"]) {
            return Ok(false);
        }
        self.git_ok(&["commit", "--quiet", "-m", message])?;
        Ok(true)
    }

    /// A fresh machine may not have `~/.gitconfig` yet; fall back to the
    /// repository owner so the cache can always commit.
    pub fn ensure_identity(&self, fallback_login: &str) -> Result<()> {
        let has_name = self
            .git(&["config", "user.name"])
            .map(|name| !name.trim().is_empty())
            .unwrap_or(false);
        if !has_name {
            self.git_ok(&["config", "user.name", fallback_login])?;
        }
        let has_email = self
            .git(&["config", "user.email"])
            .map(|email| !email.trim().is_empty())
            .unwrap_or(false);
        if !has_email {
            self.git_ok(&[
                "config",
                "user.email",
                &format!("{fallback_login}@users.noreply.github.com"),
            ])?;
        }
        Ok(())
    }

    pub fn push_upstream(&self) -> Result<()> {
        self.git_ok(&["push", "--quiet", "-u", "origin", &self.branch])
    }
}
