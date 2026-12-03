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
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let detail = if stderr.trim().is_empty() {
            stdout.trim()
        } else {
            stderr.trim()
        };
        bail!("`{program} {}` failed: {detail}", args.join(" "));
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

pub fn gh(args: &[&str]) -> Result<String> {
    run("gh", args, None)
}

pub fn gh_login() -> Result<String> {
    let out = gh(&["api", "user", "--jq", ".login"])
        .context("resolving authenticated GitHub user via `gh api user`")?;
    let login = out.trim().to_string();
    if login.is_empty() {
        bail!("`gh api user --jq .login` returned an empty username");
    }
    Ok(login)
}

pub fn repo_exists(slug: &str) -> Result<bool> {
    let output = Command::new("gh")
        .args(["repo", "view", slug, "--json", "name"])
        .output()
        .context("running `gh`")?;
    Ok(output.status.success())
}

pub fn owner_from_slug(slug: &str) -> &str {
    if slug.contains("://") || slug.starts_with('/') {
        return "agentfiles";
    }
    slug.split('/').next().unwrap_or("agentfiles")
}

fn remote_url(slug: &str) -> String {
    if slug.contains("://") || slug.starts_with('/') {
        slug.to_string()
    } else {
        format!("https://github.com/{slug}.git")
    }
}

/// Ephemeral shallow clone in a temporary directory; automatically deleted on drop.
pub struct EphemeralRepo {
    _tempdir: tempfile::TempDir,
    pub dir: PathBuf,
    pub branch: String,
    pub remote: String,
}

impl EphemeralRepo {
    pub fn clone_shallow(remote: &str, branch: &str) -> Result<Self> {
        let tempdir = tempfile::Builder::new()
            .prefix("agentfiles-repo-")
            .tempdir()
            .context("creating temporary clone directory")?;
        let dir = tempdir.path().join("repo");
        let dir_str = dir.to_string_lossy().to_string();
        let url = remote_url(remote);

        let shallow = Command::new("git")
            .args([
                "clone",
                "--quiet",
                "--depth=1",
                "--branch",
                branch,
                &url,
                &dir_str,
            ])
            .output()
            .context("running `git clone`")?;

        if !shallow.status.success() {
            if dir.exists() {
                let _ = std::fs::remove_dir_all(&dir);
            }
            run("git", &["clone", "--quiet", &url, &dir_str], None)?;
            let repo = Self {
                _tempdir: tempdir,
                dir,
                branch: branch.to_string(),
                remote: remote.to_string(),
            };
            if repo.has_commits() {
                let err = String::from_utf8_lossy(&shallow.stderr);
                bail!("branch '{branch}' not found in {remote}: {}", err.trim());
            }
            repo.git_ok(&["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")])?;
            return Ok(repo);
        }

        Ok(Self {
            _tempdir: tempdir,
            dir,
            branch: branch.to_string(),
            remote: remote.to_string(),
        })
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

    /// Ensure git user.name and user.email exist locally on the ephemeral clone.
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

    /// Stage `paths`, commit if staged diff is non-empty, and push to origin.
    pub fn commit_and_push(
        &self,
        paths: &[&str],
        message: &str,
        fallback_login: &str,
    ) -> Result<bool> {
        self.ensure_identity(fallback_login)?;
        let mut add_args = vec!["add", "-A", "--"];
        add_args.extend_from_slice(paths);
        self.git_ok(&add_args)?;

        if self.try_git(&["diff", "--cached", "--quiet"]) {
            return Ok(false);
        }
        self.git_ok(&["commit", "--quiet", "-m", message])?;
        self.git_ok(&["push", "--quiet", "-u", "origin", &self.branch])?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ephemeral_repo_handles_empty_then_shallow_clone_and_cleans_up() {
        let tmp = tempfile::tempdir().unwrap();
        let bare = tmp.path().join("remote.git");
        run("git", &["init", "--bare", bare.to_str().unwrap()], None).unwrap();
        let slug = bare.to_str().unwrap();

        let clone_dir;
        {
            let repo = EphemeralRepo::clone_shallow(slug, "main").unwrap();
            clone_dir = repo.dir.clone();
            assert!(!repo.has_commits());
            std::fs::write(repo.dir.join("README.md"), "# test\n").unwrap();
            assert!(
                repo.commit_and_push(&["README.md"], "init", "tester")
                    .unwrap()
            );
        }
        assert!(!clone_dir.exists(), "temp clone must be deleted on drop");

        let repo2 = EphemeralRepo::clone_shallow(slug, "main").unwrap();
        assert!(repo2.has_commits());
        assert_eq!(
            std::fs::read_to_string(repo2.dir.join("README.md")).unwrap(),
            "# test\n"
        );
        std::fs::write(repo2.dir.join("mcps.toml"), "").unwrap();
        assert!(
            repo2
                .commit_and_push(&["mcps.toml"], "add mcps", "tester")
                .unwrap()
        );
    }
}
