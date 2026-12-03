use crate::config::{Conflict, ItemOptions, LocalConfig, RepoConfig};
use crate::path;
use crate::render::{Renderer, read_secrets};
use crate::repo::{self, Repo};
use crate::sync::{self, PullMode, PushMode};
use anyhow::{Context as _, Result, bail};
use clap::ValueEnum;
use std::collections::{BTreeMap, BTreeSet};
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

    pub fn repo_fetched(&self, config: &LocalConfig) -> Result<Repo> {
        Repo::ensure_fetched(&config.remote, &self.cache_dir(config), &config.branch)
    }

    pub fn open_repo(&self, config: &LocalConfig) -> Repo {
        Repo::open(&self.cache_dir(config), &config.branch)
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
    let next_config =
        build_local_config(previous, remote.clone(), branch.clone(), ctx.cache.clone());

    let exists = repo::repo_exists(&remote)?;
    if !exists {
        println!("creating private repository {remote}");
        repo::gh(&["repo", "create", &remote, "--private"])?;
    }

    let repository = Repo::ensure(&remote, &next_config.cache, &branch)?;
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
        scaffold(&repository, &remote)?;
    }

    next_config.save(&ctx.config_path())?;

    println!("upstream: {remote}");
    println!("next: dotfiles remote-list");
    Ok(())
}

fn build_local_config(
    previous: Option<LocalConfig>,
    remote: String,
    branch: String,
    default_cache: PathBuf,
) -> LocalConfig {
    match previous {
        Some(prev) if prev.remote == remote => {
            let cache = if prev.cache.as_os_str().is_empty() {
                default_cache
            } else {
                prev.cache
            };
            LocalConfig {
                remote,
                branch,
                cache,
                tracked: prev.tracked,
                items: prev.items,
            }
        }
        _ => LocalConfig {
            remote,
            branch,
            cache: default_cache,
            tracked: Vec::new(),
            items: BTreeMap::new(),
        },
    }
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

fn scaffold(repository: &Repo, remote: &str) -> Result<()> {
    let dir = &repository.dir;
    std::fs::write(dir.join(".dotfiles.toml"), "version = 1\n")?;
    ensure_gitignore(&dir.join(".gitignore"))?;
    write_if_absent(
        &dir.join("secrets.env.example"),
        "# Copy to secrets.env (gitignored). Values replace {{NAME}} placeholders.\n\
         # EXAMPLE_TOKEN=replace-me\n",
    )?;
    write_if_absent(&dir.join("README.md"), REPOSITORY_README)?;
    write_if_absent(&dir.join("install.sh"), &repository_install_sh(remote))?;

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

fn ensure_gitignore(path: &Path) -> Result<()> {
    let required = ["secrets.env", "*.pulled"];
    if !path.exists() {
        std::fs::write(path, "secrets.env\n*.pulled\n")?;
        return Ok(());
    }
    let mut content = std::fs::read_to_string(path)?;
    let existing: BTreeSet<String> = content
        .lines()
        .map(|line| line.trim().to_string())
        .collect();
    let missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|entry| !existing.contains(*entry))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    for entry in missing {
        content.push_str(entry);
        content.push('\n');
    }
    std::fs::write(path, content)?;
    Ok(())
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

fn repository_install_sh(remote: &str) -> String {
    format!(
        "\
#!/usr/bin/env bash
set -euo pipefail
command -v dotfiles >/dev/null || {{
  echo 'dotfiles-cli is not installed. Install it with:' >&2
  echo '  curl -fsSL https://raw.githubusercontent.com/chof64/dotfiles-cli/main/install.sh | sh' >&2
  exit 1
}}
dotfiles setup \"${{1:-{remote}}}\"
dotfiles remote-list
"
    )
}

pub fn add(ctx: &Context, selectors: Vec<String>, excludes: Vec<String>) -> Result<()> {
    if selectors.is_empty() {
        bail!("add needs at least one path");
    }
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

        let options = if excludes.is_empty() {
            upstream.items.get(&item).cloned().unwrap_or_default()
        } else {
            let mut opts = upstream.items.get(&item).cloned().unwrap_or_default();
            opts.exclude = excludes.clone();
            config.items.insert(item.clone(), opts.clone());
            opts
        };
        let walked = sync::walk(&local, &options)?;
        config.track(&item);
        println!("added {item} ({} files)", walked.files.len());
        if !walked.symlinks.is_empty() {
            println!("  note: {} symlinks skipped on push", walked.symlinks.len());
        }
    }
    ctx.save(&config)
}

pub fn remove(ctx: &Context, selectors: Vec<String>) -> Result<()> {
    if selectors.is_empty() {
        bail!("remove needs at least one path");
    }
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
    if selectors.is_empty() {
        bail!("remote-remove needs at least one path");
    }
    let config = ctx.load()?;
    let repository = ctx.repo(&config)?;
    repository.ensure_identity(owner(&config.remote))?;
    let config_path = repository.dir.join(".dotfiles.toml");
    let mut upstream = RepoConfig::load(&config_path)?;
    let cwd = std::env::current_dir()?;
    let start_head = repository.head().ok();

    let mut run = || -> Result<()> {
        for selector in &selectors {
            let item = path::normalize(selector, &cwd, &ctx.home)?;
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
    };

    if let Err(err) = run() {
        repository.reset_or_clean(start_head.as_deref());
        return Err(err);
    }
    Ok(())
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
    let repository = ctx.repo_fetched(&config)?;
    repository.ensure_identity(owner(&config.remote))?;
    let before = repository.head().ok();
    let remote = repository.remote_head();
    let cwd = std::env::current_dir()?;

    let items = if selectors.is_empty() {
        let mut items = Vec::new();
        for item in &config.tracked {
            if ctx.home.join(item).exists() {
                items.push(item.clone());
            } else {
                println!("skip {item}: not present locally");
            }
        }
        items
    } else {
        let mut items = Vec::new();
        let mut seen = BTreeSet::new();
        for selector in selectors {
            let item = path::normalize(&selector, &cwd, &ctx.home)?;
            if !ctx.home.join(&item).exists() {
                bail!("{item}: does not exist locally");
            }
            if seen.insert(item.clone()) {
                items.push(item);
            }
        }
        items
    };

    if items.is_empty() {
        bail!("nothing to push — `dotfiles add <path>` first");
    }

    if let (Some(before_rev), Some(remote_rev)) = (&before, &remote)
        && before_rev != remote_rev
        && !flags.force
    {
        let changed = repository.changed_files(before_rev, remote_rev)?;
        for item in &items {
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

    if !flags.dry_run {
        repository.fast_forward()?;
    }

    let config_path = repository.dir.join(".dotfiles.toml");
    let mut upstream = RepoConfig::load_or_default(&config_path)?;
    let renderer = ctx.renderer(&config)?;

    for item in &items {
        if !config.is_tracked(item) {
            ensure_no_overlap(item, &config, &upstream)?;
            config.track(item);
            if !flags.dry_run {
                println!("tracked {item}");
            }
        }
    }

    let start_head = repository.head().ok();
    let mut run = || -> Result<()> {
        let secrets_file = cache.join("secrets.env");
        let host = repo::hostname();
        let mut committed = 0;

        for item in &items {
            let options = config.options_for(item, &upstream);

            let missing = missing_upstream_secrets(&repository.dir.join(item), &renderer)?;
            if !missing.is_empty() {
                bail!(
                    "{item}: upstream contains unconfigured secret placeholder(s) {} ({} is {})",
                    missing.join(", "),
                    secrets_file.display(),
                    if secrets_file.exists() {
                        "missing those keys"
                    } else {
                        "missing"
                    }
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
            warn_tokens(&ctx.home.join(item), &options, &renderer);
            if flags.dry_run {
                continue;
            }

            if config.items.contains_key(item) {
                upstream.items.insert(item.clone(), options.clone());
            } else {
                upstream
                    .items
                    .entry(item.clone())
                    .or_insert_with(|| options.clone());
            }
            upstream.save(&config_path)?;
            repository.git(&["add", "-A", "--", item.as_str(), ".dotfiles.toml"])?;
            if repository.commit_if_staged(&format!(
                "push {item} from {host} ({})",
                std::env::consts::OS
            ))? {
                committed += 1;
            }
        }

        if flags.dry_run {
            println!("dry run: nothing committed");
            return Ok(());
        }
        if committed == 0 {
            println!("nothing to commit");
            return Ok(());
        }

        repository
            .push_upstream()
            .context("pushing upstream; cache reset")
    };

    if let Err(err) = run() {
        if !flags.dry_run {
            repository.reset_or_clean(start_head.as_deref());
        }
        return Err(err);
    }
    if flags.dry_run {
        return Ok(());
    }
    for item in &items {
        config.items.remove(item);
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

    let mut items = Vec::with_capacity(selectors.len());
    for selector in selectors {
        let item = path::normalize(&selector, &cwd, &ctx.home)?;
        if !upstream.items.contains_key(&item) {
            bail!("{item}: not declared upstream — run `dotfiles remote-list`");
        }
        if !config.is_tracked(&item) {
            ensure_no_overlap(&item, &config, &upstream)?;
        }
        items.push(item);
    }

    for item in &items {
        let options = config.options_for(item, &upstream);
        let conflict = flags.on_conflict.unwrap_or_else(|| options.conflict());

        let stats = sync::pull_files(
            &ctx.home,
            &repository.dir,
            item,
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
            config.track(item);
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
        let mut local: BTreeMap<String, PathBuf> = BTreeMap::new();
        for file in local_walked.files {
            local.insert(file.rel, file.abs);
        }

        let mut remote: BTreeMap<String, PathBuf> = BTreeMap::new();
        let mut remote_symlinks = Vec::new();
        let remote_walked = sync::walk_raw(&repo_root)?;
        for file in remote_walked.files {
            if sync::excluded(&file.rel, &options) {
                continue;
            }
            remote.insert(file.rel, file.abs);
        }
        for sym in remote_walked.symlinks {
            if !sym.is_empty() && sync::excluded(&sym, &options) {
                continue;
            }
            remote_symlinks.push(sym);
        }

        let mut local_only = Vec::new();
        let mut upstream_only = Vec::new();
        let mut differing = Vec::new();

        for (rel, local_path) in &local {
            match remote.get(rel) {
                None => local_only.push(rel.clone()),
                Some(remote_path) => {
                    let local_bytes = std::fs::read(local_path)?;
                    let remote_bytes = renderer.render(&std::fs::read(remote_path)?);
                    if local_bytes != remote_bytes
                        || !sync::same_executable(local_path, remote_path)?
                    {
                        differing.push(rel.clone());
                    }
                }
            }
        }
        for rel in remote.keys() {
            if !local.contains_key(rel) {
                upstream_only.push(rel.clone());
            }
        }
        for sym in remote_symlinks {
            upstream_only.push(sym);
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
                println!("  local only  {}", display_rel(item, rel));
            }
            for rel in &upstream_only {
                println!("  upstream    {}", display_rel(item, rel));
            }
            for rel in &differing {
                println!("  differs     {}", display_rel(item, rel));
            }
        }
    }

    if selectors.is_empty() {
        for (link, target) in &upstream.links {
            let norm_link = path::normalize(link, &ctx.home, &ctx.home)
                .with_context(|| format!("invalid link path {link}"))?;
            let norm_target = path::normalize(target, &ctx.home, &ctx.home)
                .with_context(|| format!("invalid link target {target}"))?;
            let link_path = ctx.home.join(&norm_link);
            let expected = ctx.home.join(&norm_target);
            if !std::fs::read_link(&link_path).is_ok_and(|cur| cur == expected) {
                println!("{norm_link:<44} link drift");
                drift = true;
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

fn display_rel<'a>(item: &'a str, rel: &'a str) -> &'a str {
    if rel.is_empty() { item } else { rel }
}

fn owner(remote: &str) -> &str {
    remote
        .split('/')
        .find(|part| !part.is_empty() && !part.ends_with(':'))
        .unwrap_or("dotfiles")
}

fn ensure_no_overlap(item: &str, config: &LocalConfig, upstream: &RepoConfig) -> Result<()> {
    for other in &config.tracked {
        if overlaps(item, other) {
            bail!("{item}: overlaps {other}");
        }
    }
    for other in upstream.items.keys() {
        if item != other && overlaps(item, other) {
            bail!("{item}: overlaps {other}");
        }
    }
    Ok(())
}

fn overlaps(a: &str, b: &str) -> bool {
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

fn missing_upstream_secrets(root: &Path, renderer: &Renderer) -> Result<Vec<String>> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut missing = BTreeSet::new();
    for file in sync::walk_raw(root)?.files {
        for name in renderer.missing_secrets(&std::fs::read(&file.abs)?) {
            missing.insert(name);
        }
    }
    Ok(missing.into_iter().collect())
}

fn warn_tokens(root: &Path, options: &ItemOptions, renderer: &Renderer) {
    const MARKERS: &[&str] = &["gho_", "ghp_", "sk-", "AKIA"];
    let Ok(walked) = sync::walk(root, options) else {
        return;
    };
    for file in walked.files {
        let Ok(bytes) = std::fs::read(&file.abs) else {
            continue;
        };
        let reversed = renderer.reverse(&bytes);
        let Ok(text) = std::str::from_utf8(&reversed) else {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_local_config_preserves_tracking_for_same_remote() {
        let mut items = BTreeMap::new();
        items.insert(
            ".agents".to_string(),
            ItemOptions {
                exclude: vec![".build".to_string()],
                on_conflict: None,
            },
        );
        let prev = LocalConfig {
            remote: "alice/dotfiles".to_string(),
            branch: "main".to_string(),
            cache: PathBuf::from("/custom/cache"),
            tracked: vec![".agents".to_string()],
            items,
        };

        let same = build_local_config(
            Some(prev.clone()),
            "alice/dotfiles".to_string(),
            "main".to_string(),
            PathBuf::from("/default/cache"),
        );
        assert_eq!(same.tracked, vec![".agents".to_string()]);
        assert_eq!(same.cache, PathBuf::from("/custom/cache"));
        assert!(same.items.contains_key(".agents"));

        let switched = build_local_config(
            Some(prev),
            "alice/work".to_string(),
            "main".to_string(),
            PathBuf::from("/default/cache"),
        );
        assert!(switched.tracked.is_empty());
        assert!(switched.items.is_empty());
        assert_eq!(switched.cache, PathBuf::from("/default/cache"));
    }
}
