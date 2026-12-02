use crate::config::{Conflict, ItemOptions};
use crate::render::Renderer;
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

const DENY_DIRS: &[&str] = &[".git", "sessions", "logs", "backups"];
const DENY_FILES: &[&str] = &["auth.json", "installation_id", "history.jsonl", ".DS_Store"];
const DENY_SUFFIXES: &[&str] = &[".lock", ".sqlite", ".sqlite-wal", ".sqlite-shm", ".pulled"];

#[derive(Debug, Clone)]
pub struct FileEntry {
    /// Path relative to the item root. Empty for a single-file item.
    pub rel: String,
    pub abs: PathBuf,
}

#[derive(Debug, Default)]
pub struct Walked {
    pub files: Vec<FileEntry>,
    pub symlinks: Vec<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub conflicts: usize,
}

impl Stats {
    pub fn summary(&self) -> String {
        let mut out = format!("+{} ~{} -{}", self.added, self.updated, self.removed);
        if self.conflicts > 0 {
            out.push_str(&format!(" conflict {}", self.conflicts));
        }
        out
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct PushMode {
    pub prune: bool,
    pub allow_empty: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct PullMode {
    pub conflict: Conflict,
    pub dry_run: bool,
}

pub fn denied(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    DENY_FILES.contains(&name)
        || DENY_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
        || rel.split('/').any(|part| DENY_DIRS.contains(&part))
}

pub fn excluded(rel: &str, options: &ItemOptions) -> bool {
    options.exclude.iter().any(|pattern| {
        let pattern = pattern.trim_end_matches('/');
        if pattern.is_empty() {
            return false;
        }
        if pattern.contains('/') {
            rel == pattern || rel.starts_with(&format!("{pattern}/"))
        } else {
            rel.split('/').any(|part| part == pattern)
        }
    })
}

pub fn walk(root: &Path, options: &ItemOptions) -> Result<Walked> {
    walk_inner(root, Some(options))
}

pub fn walk_raw(root: &Path) -> Result<Walked> {
    walk_inner(root, None)
}

fn walk_inner(root: &Path, options: Option<&ItemOptions>) -> Result<Walked> {
    let mut walked = Walked::default();
    if !root.exists() {
        bail!("{} does not exist", root.display());
    }
    if root.is_file() {
        walked.files.push(FileEntry {
            rel: String::new(),
            abs: root.to_path_buf(),
        });
        return Ok(walked);
    }

    for entry in WalkDir::new(root).follow_links(false).sort_by_file_name() {
        let entry = entry.with_context(|| format!("walking {}", root.display()))?;
        let path = entry.path();
        if path == root {
            continue;
        }
        let rel = path
            .strip_prefix(root)?
            .to_string_lossy()
            .replace('\\', "/");

        if entry.file_type().is_symlink() {
            walked.symlinks.push(rel);
            continue;
        }
        if entry.file_type().is_dir() {
            continue;
        }
        if denied(&rel) {
            continue;
        }
        if let Some(options) = options
            && excluded(&rel, options)
        {
            continue;
        }
        walked.files.push(FileEntry {
            rel,
            abs: path.to_path_buf(),
        });
    }
    Ok(walked)
}

/// Copy an item from `$HOME` into the repository, reverse-rendering placeholders.
pub fn push_files(
    home: &Path,
    repo_dir: &Path,
    item: &str,
    options: &ItemOptions,
    renderer: &Renderer,
    mode: PushMode,
) -> Result<Stats> {
    let source_root = home.join(item);
    let target_root = repo_dir.join(item);
    let walked = walk(&source_root, options)?;

    if walked.files.is_empty() && !mode.allow_empty {
        bail!("{item} resolves to zero files; refusing to push (use --allow-empty to override)");
    }

    let mut stats = Stats::default();
    let mut wanted = BTreeSet::new();

    for file in &walked.files {
        let bytes = renderer.reverse(&std::fs::read(&file.abs)?);
        let target = if file.rel.is_empty() {
            target_root.clone()
        } else {
            target_root.join(&file.rel)
        };
        wanted.insert(file.rel.clone());

        if target.exists() {
            if std::fs::read(&target)? == bytes {
                stats.unchanged += 1;
                continue;
            }
            stats.updated += 1;
        } else {
            stats.added += 1;
        }

        if mode.dry_run {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, bytes).with_context(|| format!("writing {}", target.display()))?;
    }

    if mode.prune && target_root.is_dir() {
        for file in walk_raw(&target_root)?.files {
            if file.rel.is_empty() || wanted.contains(&file.rel) {
                continue;
            }
            if mode.dry_run {
                stats.removed += 1;
                continue;
            }
            std::fs::remove_file(&file.abs)?;
            stats.removed += 1;
        }
    }

    Ok(stats)
}

/// Copy an item from the repository into `$HOME`, rendering placeholders.
pub fn pull_files(
    home: &Path,
    repo_dir: &Path,
    item: &str,
    options: &ItemOptions,
    renderer: &Renderer,
    mode: PullMode,
    backup_root: Option<&Path>,
) -> Result<Stats> {
    let source_root = repo_dir.join(item);
    if !source_root.exists() {
        bail!("{item} is not present upstream");
    }
    let target_root = home.join(item);
    let walked = walk(&source_root, options)?;
    let mut stats = Stats::default();

    for file in &walked.files {
        let rendered = renderer.render(&std::fs::read(&file.abs)?);
        let target = if file.rel.is_empty() {
            target_root.clone()
        } else {
            target_root.join(&file.rel)
        };

        if !target.exists() {
            stats.added += 1;
            if mode.dry_run {
                continue;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, rendered)?;
            continue;
        }

        if std::fs::read(&target)? == rendered {
            stats.unchanged += 1;
            continue;
        }

        match mode.conflict {
            Conflict::Suffix => {
                stats.conflicts += 1;
                if mode.dry_run {
                    continue;
                }
                let pulled = suffix(&target);
                if pulled.exists() && std::fs::read(&pulled)? != rendered {
                    // Keep a reconcile copy that was already edited by hand.
                    continue;
                }
                if let Some(parent) = pulled.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&pulled, rendered)?;
            }
            Conflict::Overwrite => {
                stats.updated += 1;
                if mode.dry_run {
                    continue;
                }
                if let Some(root) = backup_root {
                    let backup = if file.rel.is_empty() {
                        root.join(item)
                    } else {
                        root.join(item).join(&file.rel)
                    };
                    if let Some(parent) = backup.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::copy(&target, &backup)?;
                }
                std::fs::write(&target, rendered)?;
            }
        }
    }

    Ok(stats)
}

/// Recreate the declared symlinks. Never clobbers a real file.
pub fn apply_links(home: &Path, links: &BTreeMap<String, String>) -> Result<Vec<String>> {
    let mut blocked = Vec::new();
    for (link, target) in links {
        let link_path = home.join(link);
        let target_path = home.join(target);

        if let Ok(existing) = std::fs::read_link(&link_path)
            && existing == target_path
        {
            continue;
        }
        if link_path.symlink_metadata().is_ok() {
            blocked.push(link.clone());
            continue;
        }
        if let Some(parent) = link_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::os::unix::fs::symlink(&target_path, &link_path)
            .with_context(|| format!("linking {}", link_path.display()))?;
    }
    Ok(blocked)
}

fn suffix(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".pulled");
    PathBuf::from(name)
}
