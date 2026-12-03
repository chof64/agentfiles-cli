use crate::config::{Conflict, ItemOptions, LocalConfig, RepoConfig};
use crate::path;
use crate::render::{Renderer, read_secrets};
use crate::repo::{self, Repo};
use crate::sync::{self, PullMode, PushMode};
use anyhow::{Context as _, Result, bail};
use clap::ValueEnum;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum OnExisting {
    /// Leave the repository untouched.
    #[default]
    Cancel,
    /// Adopt it as-is; its content becomes upstream.
    Keep,
    /// Delete everything that is not a repository file, then adopt it.
    Lean,
}

pub struct Context {
    pub home: PathBuf,
    pub config_dir: PathBuf,
    pub cache: PathBuf,
}

impl Context {
    pub fn discover() -> Result<Self> {
        // Keep `$HOME` as given: rendered files contain that spelling, and the
        // OS resolves symlinked homes on access. `path::normalize` canonicalizes
        // for comparison.
        let home = path::home()?;
        Ok(Self {
            config_dir: home.join(".config/dotfiles"),
            cache: home.join(".local/share/dotfiles/repo"),
            home,
        })
    }

    pub fn config_path(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }

    pub fn load(&self) -> Result<LocalConfig> {
        LocalConfig::load(&self.config_path()).with_context(|| {
            format!(
                "not set up yet — run `dotfiles setup` (looked for {})",
                self.config_path().display()
            )
        })
    }

    pub fn save(&self, config: &LocalConfig) -> Result<()> {
        config.save(&self.config_path())
    }

    pub fn cache_dir(&self, config: &LocalConfig) -> PathBuf {
        if config.cache.as_os_str().is_empty() {
            self.cache.clone()
        } else {
            config.cache.clone()
        }
    }

    pub fn repo(&self, config: &LocalConfig) -> Result<Repo> {
        Repo::ensure(&config.remote, &self.cache_dir(config), &config.branch)
    }

    pub fn open_repo(&self, config: &LocalConfig) -> Repo {
        Repo::open(&self.cache_dir(config), &config.branch)
    }

    pub fn repo_config_path(&self, config: &LocalConfig) -> PathBuf {
        self.cache_dir(config).join(".dotfiles.toml")
    }

    pub fn renderer(&self, config: &LocalConfig) -> Result<Renderer> {
        let secrets = read_secrets(&self.cache_dir(config).join("secrets.env"))?;
        Ok(Renderer::new(&self.home, secrets))
    }

    pub fn backups(&self) -> PathBuf {
        self.home.join(".local/state/dotfiles/backups")
    }
}

pub fn setup(ctx: &Context, remote: Option<String>, on_existing: OnExisting) -> Result<()> {
    repo::run("gh", &["auth", "status"], None)
        .context("gh is not authenticated — run `gh auth login`")?;

    let previous = LocalConfig::load(&ctx.config_path()).ok();
    let remote = remote
        .or_else(|| previous.as_ref().map(|config| config.remote.clone()))
        .unwrap_or_else(|| "chof64/dotfiles".to_string());
    let branch = previous
        .as_ref()
        .map(|config| config.branch.clone())
        .unwrap_or_else(|| "main".to_string());

    let exists = repo::repo_exists(&remote)?;
    if !exists {
        println!("creating private repository {remote}");
        repo::gh(&["repo", "create", &remote, "--private"])?;
    }

    let repository = Repo::ensure(&remote, &ctx.cache, &branch)?;
    repository.ensure_identity(owner(&remote))?;
    let config_path = repository.dir.join(".dotfiles.toml");

    if exists && !config_path.exists() {
        match on_existing {
            OnExisting::Cancel => bail!(
                "{remote} exists but was not created by dotfiles; nothing changed.\n\
                 re-run with --on-existing keep (adopt as-is) or --on-existing lean (clear it first)"
            ),
            OnExisting::Keep => println!("adopting {remote} as-is"),
            OnExisting::Lean => {
                println!("clearing {remote} down to repository files");
                lean(&repository)?;
            }
        }
    }

    if !config_path.exists() {
        scaffold(&repository)?;
    }

    LocalConfig {
        remote: remote.clone(),
        branch,
        cache: ctx.cache.clone(),
        tracked: Vec::new(),
        items: BTreeMap::new(),
    }
    .save(&ctx.config_path())?;

    println!("upstream: {remote}");
    println!("next: dotfiles remote-list");
    Ok(())
}

fn lean(repository: &Repo) -> Result<()> {
    for entry in std::fs::read_dir(&repository.dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name == ".git" || path::REPO_ONLY.contains(&name.as_str()) {
            continue;
        }
        let target = entry.path();
        if target.is_dir() {
            std::fs::remove_dir_all(&target)?;
        } else {
            std::fs::remove_file(&target)?;
        }
    }
    repository.git(&["add", "-A"])?;
    repository.commit_if_staged("setup: clear unmanaged files")?;
    repository.push_upstream()
}

fn scaffold(repository: &Repo) -> Result<()> {
    let dir = &repository.dir;
    std::fs::write(dir.join(".dotfiles.toml"), "version = 1\n")?;
    write_if_absent(&dir.join(".gitignore"), "secrets.env\n*.pulled\n")?;
    write_if_absent(
        &dir.join("secrets.env.example"),
        "# Copy to secrets.env (gitignored). Values replace {{NAME}} placeholders.\n\
         # EXAMPLE_TOKEN=replace-me\n",
    )?;
    write_if_absent(&dir.join("README.md"), REPOSITORY_README)?;
    write_if_absent(&dir.join("install.sh"), REPOSITORY_INSTALL_SH)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join("install.sh");
        if path.exists() {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
        }
    }

    repository.git(&["add", "-A"])?;
    repository.commit_if_staged("setup: initialise dotfiles repository")?;
    repository.push_upstream()
}

fn write_if_absent(path: &Path, content: &str) -> Result<()> {
    if !path.exists() {
        std::fs::write(path, content)?;
    }
    Ok(())
}

const REPOSITORY_README: &str = "\
# dotfiles

Managed by [dotfiles-cli](https://github.com/chof64/dotfiles-cli).

**Only `dotfiles` should modify this repository.** Files here are mirrored from
`$HOME`; edits are overwritten by the next `dotfiles push`. Use `dotfiles push`,
`dotfiles pull` and `dotfiles fetch` instead of editing directly.

`.dotfiles.toml` is the single tool-managed file: it lists the items in this
repository and their options. `secrets.env` is gitignored; copy
`secrets.env.example` and fill it in.
";

const REPOSITORY_INSTALL_SH: &str = "\
#!/usr/bin/env bash
set -euo pipefail
command -v dotfiles >/dev/null || {
  echo 'dotfiles-cli is not installed. Install it with:' >&2
  echo '  curl -fsSL https://raw.githubusercontent.com/chof64/dotfiles-cli/main/install.sh | sh' >&2
  exit 1
}
dotfiles setup \"${1:-chof64/dotfiles}\"
dotfiles remote-list
";

pub fn add(ctx: &Context, selectors: Vec<String>, excludes: Vec<String>) -> Result<()> {
    let mut config = ctx.load()?;
    let repository = ctx.open_repo(&config);
    let upstream = RepoConfig::load_or_default(&repository.dir.join(".dotfiles.toml"))?;
    let cwd = std::env::current_dir()?;

    for selector in selectors {
        let item = path::normalize(&selector, &cwd, &ctx.home)?;
        let local = ctx.home.join(&item);
        if !local.exists() {
            bail!("{item}: does not exist locally");
        }
        ensure_no_overlap(&item, &config, &upstream)?;

        let options = ItemOptions {
            exclude: excludes.clone(),
            on_conflict: None,
        };
        let walked = sync::walk(&local, &options)?;
        config.track(&item);
        config.items.insert(item.clone(), options);
        println!("added {item} ({} files)", walked.files.len());
        if !walked.symlinks.is_empty() {
            println!("  note: {} symlinks skipped on push", walked.symlinks.len());
        }
    }
    ctx.save(&config)
}

pub fn remove(ctx: &Context, selectors: Vec<String>) -> Result<()> {
    let mut config = ctx.load()?;
    let repository = ctx.open_repo(&config);
    let upstream = RepoConfig::load_or_default(&repository.dir.join(".dotfiles.toml"))?;
    let cwd = std::env::current_dir()?;

    for selector in selectors {
        let item = path::normalize(&selector, &cwd, &ctx.home)?;
        if !config.is_tracked(&item) {
            bail!("{item}: not tracked on this machine");
        }
        config.untrack(&item);
        println!("untracked {item}");
        if upstream.items.contains_key(&item) {
            println!("  note: still upstream — `dotfiles remote-remove {item}` to delete it there");
        }
    }
    ctx.save(&config)
}

pub fn list(ctx: &Context) -> Result<()> {
    let config = ctx.load()?;
    let repository = ctx.open_repo(&config);
    if !repository.dir.join(".git").exists() {
        bail!("cache missing — run `dotfiles setup`");
    }
    let upstream = RepoConfig::load_or_default(&repository.dir.join(".dotfiles.toml"))?;

    if config.tracked.is_empty() {
        println!("nothing tracked on this machine — `dotfiles add <path>`");
        return Ok(());
    }
    for item in &config.tracked {
        let local = ctx.home.join(item);
        let (exists, count) = match sync::walk(&local, &config.options_for(item, &upstream)) {
            Ok(walked) => ("yes", walked.files.len()),
            Err(_) => ("no", 0),
        };
        let upstream_marker = if upstream.items.contains_key(item) {
            "upstream"
        } else {
            "-"
        };
        println!("{item:<44} {count:>4} files  local:{exists:<3} {upstream_marker}");
    }
    Ok(())
}

pub fn remote_list(ctx: &Context) -> Result<()> {
    let config = ctx.load()?;
    let repository = ctx.open_repo(&config);
    if !repository.dir.join(".git").exists() {
        bail!("cache missing — run `dotfiles setup`");
    }
    let upstream = RepoConfig::load_or_default(&repository.dir.join(".dotfiles.toml"))?;

    if upstream.items.is_empty() {
        println!("nothing upstream — `dotfiles add <path>` then `dotfiles push`");
        return Ok(());
    }
    for item in upstream.items.keys() {
        let count = sync::walk_raw(&repository.dir.join(item))
            .map(|walked| walked.files.len())
            .unwrap_or(0);
        let when = repository
            .git(&["log", "-1", "--format=%cs", "--", item])
            .map(|out| out.trim().to_string())
            .unwrap_or_default();
        let tracked = if config.is_tracked(item) {
            "tracked"
        } else {
            "-"
        };
        println!("{item:<44} {count:>4} files  {when:<12} {tracked}");
    }
    Ok(())
}

pub fn remote_remove(ctx: &Context, selectors: Vec<String>) -> Result<()> {
    let config = ctx.load()?;
    let repository = ctx.repo(&config)?;
    repository.ensure_identity(owner(&config.remote))?;
    let config_path = repository.dir.join(".dotfiles.toml");
    let mut upstream = RepoConfig::load(&config_path)?;
    let cwd = std::env::current_dir()?;

    for selector in selectors {
        let item = path::normalize(&selector, &cwd, &ctx.home)?;
        if upstream.items.remove(&item).is_none() {
            bail!("{item}: not present upstream");
        }
        let target = repository.dir.join(&item);
        if target.is_dir() {
            std::fs::remove_dir_all(&target)?;
        } else if target.exists() {
            std::fs::remove_file(&target)?;
        }
        upstream.save(&config_path)?;
        repository.git(&["add", "-A", "--", item.as_str(), ".dotfiles.toml"])?;
        repository.commit_if_staged(&format!("remote-remove {item}"))?;
        println!("removed {item} upstream");
        if config.is_tracked(&item) {
            println!("  note: still tracked here — `dotfiles remove {item}` to untrack it");
        }
    }
    repository.push_upstream()
}

pub struct PushFlags {
    pub dry_run: bool,
    pub no_prune: bool,
    pub force: bool,
    pub allow_empty: bool,
}

pub fn push(ctx: &Context, selectors: Vec<String>, flags: PushFlags) -> Result<()> {
    let mut config = ctx.load()?;
    let cache = ctx.cache_dir(&config);
    let before = if cache.join(".git").exists() {
        Repo::open(&cache, &config.branch).head().ok()
    } else {
        None
    };
    let repository = ctx.repo(&config)?;
    repository.ensure_identity(owner(&config.remote))?;
    let after = repository.head().ok();

    let config_path = repository.dir.join(".dotfiles.toml");
    let mut upstream = RepoConfig::load_or_default(&config_path)?;
    let renderer = ctx.renderer(&config)?;
    let cwd = std::env::current_dir()?;

    if let (Some(before), Some(after)) = (before, after)
        && before != after
        && !flags.force
    {
        let changed = repository.changed_files(&before, &after)?;
        for item in &config.tracked {
            if changed
                .iter()
                .any(|path| path == item || path.starts_with(&format!("{item}/")))
            {
                bail!(
                    "upstream changed {item} since your last sync — run `dotfiles fetch {item}`, \
                     or pass --force"
                );
            }
        }
    }

    let items = if selectors.is_empty() {
        let mut items = Vec::new();
        for item in config.tracked.clone() {
            if ctx.home.join(&item).exists() {
                items.push(item);
            } else {
                println!("skip {item}: not present locally");
            }
        }
        items
    } else {
        let mut items = Vec::new();
        for selector in selectors {
            let item = path::normalize(&selector, &cwd, &ctx.home)?;
            if !ctx.home.join(&item).exists() {
                bail!("{item}: does not exist locally");
            }
            if !config.is_tracked(&item) {
                ensure_no_overlap(&item, &config, &upstream)?;
                config.track(&item);
                config.items.entry(item.clone()).or_default();
                println!("tracked {item}");
            }
            items.push(item);
        }
        items
    };

    if items.is_empty() {
        bail!("nothing to push — `dotfiles add <path>` first");
    }

    let secrets_file = cache.join("secrets.env");
    let host = repo::hostname();
    let mut committed = 0;

    for item in &items {
        let options = config.options_for(item, &upstream);

        if !secrets_file.exists() && has_placeholders(&repository.dir.join(item))? {
            bail!(
                "{item}: upstream contains {{{{...}}}} placeholders but secrets.env is missing; \
                 refusing to push unrendered values"
            );
        }

        let stats = sync::push_files(
            &ctx.home,
            &repository.dir,
            item,
            &options,
            &renderer,
            PushMode {
                prune: !flags.no_prune,
                allow_empty: flags.allow_empty,
                dry_run: flags.dry_run,
            },
        )?;

        println!("{item}  {}", stats.summary());
        if !flags.dry_run {
            warn_tokens(&ctx.home.join(item), &options);
        }
        if flags.dry_run {
            continue;
        }

        upstream
            .items
            .entry(item.clone())
            .or_insert_with(|| options.clone());
        upstream.save(&config_path)?;
        repository.git(&["add", "-A", "--", item.as_str(), ".dotfiles.toml"])?;
        repository.commit_if_staged(&format!(
            "push {item} from {host} ({})",
            std::env::consts::OS
        ))?;
        committed += 1;
    }

    if flags.dry_run {
        println!("dry run: nothing committed");
        return Ok(());
    }
    if committed == 0 {
        println!("nothing to commit");
        ctx.save(&config)?;
        return Ok(());
    }

    if let Err(err) = repository.push_upstream() {
        if let Some(remote) = repository.remote_head() {
            let _ = repository.reset_to(&remote);
        }
        return Err(err.context("pushing upstream; cache reset"));
    }
    ctx.save(&config)
}

pub struct PullFlags {
    pub dry_run: bool,
    pub on_conflict: Option<Conflict>,
}

pub fn pull(ctx: &Context, selectors: Vec<String>, flags: PullFlags) -> Result<()> {
    if selectors.is_empty() {
        bail!("pull needs a target — `dotfiles remote-list`, then `dotfiles pull <path>`");
    }
    let mut config = ctx.load()?;
    let repository = ctx.repo(&config)?;
    let upstream = RepoConfig::load_or_default(&repository.dir.join(".dotfiles.toml"))?;
    let renderer = ctx.renderer(&config)?;
    let cwd = std::env::current_dir()?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        .to_string();
    let backup_root = ctx.backups().join(stamp);

    for selector in selectors {
        let item = path::normalize(&selector, &cwd, &ctx.home)?;
        let options = config.options_for(&item, &upstream);
        let conflict = flags.on_conflict.unwrap_or_else(|| options.conflict());

        let stats = sync::pull_files(
            &ctx.home,
            &repository.dir,
            &item,
            &options,
            &renderer,
            PullMode {
                conflict,
                dry_run: flags.dry_run,
            },
            Some(&backup_root),
        )?;
        println!("{item}  {}", stats.summary());

        if !flags.dry_run {
            config.track(&item);
            config
                .items
                .entry(item.clone())
                .or_insert_with(|| upstream.items.get(&item).cloned().unwrap_or_default());
        }
    }

    if !flags.dry_run {
        for link in sync::apply_links(&ctx.home, &upstream.links)? {
            println!("link blocked: {link} already exists");
        }
        ctx.save(&config)?;
    }
    Ok(())
}

pub fn fetch(ctx: &Context, selectors: Vec<String>, verbose: bool) -> Result<bool> {
    let config = ctx.load()?;
    let repository = ctx.repo(&config)?;
    let upstream = RepoConfig::load_or_default(&repository.dir.join(".dotfiles.toml"))?;
    let renderer = ctx.renderer(&config)?;
    let cwd = std::env::current_dir()?;

    let items = if selectors.is_empty() {
        config.tracked.clone()
    } else {
        selectors
            .iter()
            .map(|selector| path::normalize(selector, &cwd, &ctx.home))
            .collect::<Result<Vec<_>>>()?
    };

    if items.is_empty() {
        println!("nothing tracked on this machine — `dotfiles add <path>`");
    }

    let mut drift = false;
    for item in &items {
        let options = config.options_for(item, &upstream);
        let local_root = ctx.home.join(item);
        let repo_root = repository.dir.join(item);

        if !local_root.exists() {
            println!("{item:<44} missing   (pull to restore)");
            drift = true;
            continue;
        }
        if !repo_root.exists() {
            println!("{item:<44} new       (never pushed)");
            drift = true;
            continue;
        }

        let local_walked = sync::walk(&local_root, &options)?;
        let mut local: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for file in &local_walked.files {
            local.insert(file.rel.clone(), std::fs::read(&file.abs)?);
        }

        let mut remote: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for file in sync::walk_raw(&repo_root)?.files {
            if sync::excluded(&file.rel, &options) {
                continue;
            }
            remote.insert(
                file.rel.clone(),
                renderer.render(&std::fs::read(&file.abs)?),
            );
        }

        let mut local_only = Vec::new();
        let mut upstream_only = Vec::new();
        let mut differing = Vec::new();

        for (rel, bytes) in &local {
            match remote.get(rel) {
                None => local_only.push(rel.clone()),
                Some(other) if other != bytes => differing.push(rel.clone()),
                _ => {}
            }
        }
        for rel in remote.keys() {
            if !local.contains_key(rel) {
                upstream_only.push(rel.clone());
            }
        }

        if local_only.is_empty() && upstream_only.is_empty() && differing.is_empty() {
            println!("{item:<44} clean");
            continue;
        }

        drift = true;
        println!(
            "{item:<44} local +{} -{} ~{}",
            local_only.len(),
            upstream_only.len(),
            differing.len()
        );
        if verbose {
            for rel in &local_only {
                println!("  local only  {rel}");
            }
            for rel in &upstream_only {
                println!("  upstream    {rel}");
            }
            for rel in &differing {
                println!("  differs     {rel}");
            }
        }
    }

    let untracked: Vec<&str> = upstream
        .items
        .keys()
        .filter(|item| !config.is_tracked(item))
        .map(String::as_str)
        .collect();
    if !untracked.is_empty() {
        println!("upstream, not tracked here: {}", untracked.join(", "));
    }

    Ok(drift)
}

fn owner(remote: &str) -> &str {
    remote.split('/').next().unwrap_or("dotfiles")
}

fn ensure_no_overlap(item: &str, config: &LocalConfig, upstream: &RepoConfig) -> Result<()> {
    for other in config.tracked.iter().chain(upstream.items.keys()) {
        if overlaps(item, other) {
            bail!("{item}: overlaps {other}");
        }
    }
    Ok(())
}

fn overlaps(a: &str, b: &str) -> bool {
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

fn has_placeholders(root: &Path) -> Result<bool> {
    if !root.exists() {
        return Ok(false);
    }
    for file in sync::walk_raw(root)?.files {
        if Renderer::has_placeholder(&std::fs::read(&file.abs)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn warn_tokens(root: &Path, options: &ItemOptions) {
    const MARKERS: &[&str] = &["gho_", "ghp_", "sk-", "AKIA"];
    let Ok(walked) = sync::walk(root, options) else {
        return;
    };
    for file in walked.files {
        let Ok(bytes) = std::fs::read(&file.abs) else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        if MARKERS.iter().any(|marker| text.contains(marker)) {
            eprintln!(
                "warning: {} looks like it contains a token",
                file.abs.display()
            );
        }
    }
}
