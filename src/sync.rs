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
    if rel.is_empty() {
        return false;
    }
    options.exclude.iter().any(|pattern| {
        let mut pattern = pattern.trim();
        while let Some(rest) = pattern.strip_prefix("./") {
            pattern = rest;
        }
        let pattern = pattern.trim_start_matches('/').trim_end_matches('/');
        if pattern.is_empty() {
            return false;
        }
        if pattern.contains('/') {
            glob_match(pattern, rel)
                || rel
                    .match_indices('/')
                    .any(|(idx, _)| glob_match(pattern, &rel[..idx]))
        } else {
            rel.split('/').any(|part| glob_match(pattern, part))
        }
    })
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut match_ti) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            match_ti = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn walk(root: &Path, options: &ItemOptions) -> Result<Walked> {
    walk_inner(root, Some(options), true)
}

pub fn walk_raw(root: &Path) -> Result<Walked> {
    walk_inner(root, None, false)
}

fn walk_inner(root: &Path, options: Option<&ItemOptions>, apply_deny: bool) -> Result<Walked> {
    let mut walked = Walked::default();
    let meta = match std::fs::symlink_metadata(root) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            bail!("{} does not exist", root.display());
        }
        Err(err) => return Err(err).with_context(|| format!("inspecting {}", root.display())),
    };
    if meta.file_type().is_symlink() {
        walked.symlinks.push(String::new());
        return Ok(walked);
    }
    if meta.file_type().is_file() {
        if apply_deny
            && root
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(denied)
        {
            return Ok(walked);
        }
        walked.files.push(FileEntry {
            rel: String::new(),
            abs: root.to_path_buf(),
        });
        return Ok(walked);
    }
    if !meta.file_type().is_dir() {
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
        if !entry.file_type().is_file() {
            continue;
        }
        if apply_deny && denied(&rel) {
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

#[cfg(unix)]
pub fn same_executable(a: &Path, b: &Path) -> Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    let a_exec = (std::fs::metadata(a)?.permissions().mode() & 0o111) != 0;
    let b_exec = (std::fs::metadata(b)?.permissions().mode() & 0o111) != 0;
    Ok(a_exec == b_exec)
}

#[cfg(not(unix))]
pub fn same_executable(_a: &Path, _b: &Path) -> Result<bool> {
    Ok(true)
}

#[cfg(unix)]
fn copy_permissions(src: &Path, dst: &Path) -> Result<()> {
    let perms = std::fs::metadata(src)?.permissions();
    std::fs::set_permissions(dst, perms)?;
    Ok(())
}

#[cfg(not(unix))]
fn copy_permissions(_src: &Path, _dst: &Path) -> Result<()> {
    Ok(())
}

#[cfg(unix)]
fn sync_executable_bit(src: &Path, dst: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let src_exec = (std::fs::metadata(src)?.permissions().mode() & 0o111) != 0;
    let mut dst_perms = std::fs::metadata(dst)?.permissions();
    let mode = dst_perms.mode();
    let next = if src_exec {
        mode | ((mode & 0o444) >> 2)
    } else {
        mode & !0o111
    };
    if next != mode {
        dst_perms.set_mode(next);
        std::fs::set_permissions(dst, dst_perms)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn sync_executable_bit(_src: &Path, _dst: &Path) -> Result<()> {
    Ok(())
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
    if denied(item) {
        bail!("{item}: matches hard-deny list");
    }
    let source_root = home.join(item);
    let target_root = repo_dir.join(item);
    let walked = walk(&source_root, options)?;

    if walked.files.is_empty() && !mode.allow_empty {
        bail!("{item} resolves to zero files; refusing to push (use --allow-empty to override)");
    }

    let mut stats = Stats::default();
    let mut wanted = BTreeSet::new();

    if !mode.dry_run
        && walked.files.first().is_some_and(|f| !f.rel.is_empty())
        && let Ok(meta) = target_root.symlink_metadata()
        && !meta.is_dir()
    {
        std::fs::remove_file(&target_root)?;
    }

    for file in &walked.files {
        let bytes = renderer.reverse(&std::fs::read(&file.abs)?);
        let target = if file.rel.is_empty() {
            target_root.clone()
        } else {
            target_root.join(&file.rel)
        };
        wanted.insert(file.rel.clone());

        match target.symlink_metadata().ok() {
            None => stats.added += 1,
            Some(meta) if meta.file_type().is_symlink() => {
                stats.updated += 1;
                if !mode.dry_run {
                    std::fs::remove_file(&target)?;
                }
            }
            Some(meta) if meta.is_dir() => {
                stats.updated += 1;
                if !mode.dry_run {
                    std::fs::remove_dir_all(&target)?;
                }
            }
            Some(_) => {
                if std::fs::read(&target)? == bytes && same_executable(&file.abs, &target)? {
                    continue;
                }
                stats.updated += 1;
            }
        }

        if mode.dry_run {
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&target, bytes).with_context(|| format!("writing {}", target.display()))?;
        copy_permissions(&file.abs, &target)?;
    }

    if mode.prune && target_root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        let existing = walk_raw(&target_root)?;
        for file in existing.files {
            if file.rel.is_empty() || wanted.contains(&file.rel) {
                continue;
            }
            stats.removed += 1;
            if !mode.dry_run {
                std::fs::remove_file(&file.abs)?;
            }
        }
        for sym in existing.symlinks {
            if sym.is_empty() {
                continue;
            }
            stats.removed += 1;
            if !mode.dry_run {
                std::fs::remove_file(target_root.join(&sym))?;
            }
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
    if denied(item) {
        bail!("{item}: matches hard-deny list");
    }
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
        crate::path::ensure_within_home(target.parent().unwrap_or(home), home, item)?;

        match target.symlink_metadata().ok() {
            None => {
                stats.added += 1;
                if mode.dry_run {
                    continue;
                }
                if let Some(parent) = target.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&target, rendered)?;
                copy_permissions(&file.abs, &target)?;
            }
            Some(meta) if meta.is_dir() => {
                bail!(
                    "{} is a directory locally; cannot overwrite with a file",
                    target.display()
                );
            }
            Some(meta) if meta.file_type().is_symlink() => match mode.conflict {
                Conflict::Suffix => {
                    stats.conflicts += 1;
                    if mode.dry_run {
                        continue;
                    }
                    write_pulled_copy(&target, &file.abs, &rendered)?;
                }
                Conflict::Overwrite => {
                    stats.updated += 1;
                    if mode.dry_run {
                        continue;
                    }
                    if target.exists() {
                        backup_file(&target, item, &file.rel, backup_root)?;
                    }
                    std::fs::remove_file(&target)?;
                    std::fs::write(&target, rendered)?;
                    copy_permissions(&file.abs, &target)?;
                }
            },
            Some(_) => {
                if std::fs::read(&target)? == rendered && same_executable(&file.abs, &target)? {
                    continue;
                }
                match mode.conflict {
                    Conflict::Suffix => {
                        stats.conflicts += 1;
                        if mode.dry_run {
                            continue;
                        }
                        write_pulled_copy(&target, &file.abs, &rendered)?;
                    }
                    Conflict::Overwrite => {
                        stats.updated += 1;
                        if mode.dry_run {
                            continue;
                        }
                        backup_file(&target, item, &file.rel, backup_root)?;
                        std::fs::write(&target, rendered)?;
                        sync_executable_bit(&file.abs, &target)?;
                    }
                }
            }
        }
    }

    Ok(stats)
}

fn write_pulled_copy(target: &Path, src: &Path, rendered: &[u8]) -> Result<()> {
    let pulled = suffix(target);
    if pulled.exists() && std::fs::read(&pulled)? != rendered {
        // Keep a reconcile copy that was already edited by hand.
        return Ok(());
    }
    if let Some(parent) = pulled.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&pulled, rendered)?;
    copy_permissions(src, &pulled)
}

fn backup_file(target: &Path, item: &str, rel: &str, backup_root: Option<&Path>) -> Result<()> {
    let Some(root) = backup_root else {
        return Ok(());
    };
    let backup = if rel.is_empty() {
        root.join(item)
    } else {
        root.join(item).join(rel)
    };
    if let Some(parent) = backup.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(target, &backup)?;
    Ok(())
}

/// Recreate the declared symlinks. Never clobbers a real file.
pub fn apply_links(home: &Path, links: &BTreeMap<String, String>) -> Result<Vec<String>> {
    let mut blocked = Vec::new();
    for (link, target) in links {
        let norm_link = crate::path::normalize(link, home, home)
            .with_context(|| format!("invalid link path {link}"))?;
        let norm_target = crate::path::normalize(target, home, home)
            .with_context(|| format!("invalid link target {target}"))?;
        let link_path = home.join(&norm_link);
        let target_path = home.join(&norm_target);

        if let Ok(existing) = std::fs::read_link(&link_path)
            && existing == target_path
        {
            continue;
        }
        if link_path.symlink_metadata().is_ok() {
            blocked.push(norm_link);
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
