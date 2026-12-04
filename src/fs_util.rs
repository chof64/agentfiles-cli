use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

const DENY_DIRS: &[&str] = &[".git", "node_modules", "sessions", "logs", "backups"];
const DENY_FILES: &[&str] = &["auth.json", "installation_id", "history.jsonl", ".DS_Store"];
const DENY_SUFFIXES: &[&str] = &[".sqlite", ".sqlite-wal", ".sqlite-shm"];

pub fn home() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    if home.is_empty() {
        bail!("HOME is empty");
    }
    Ok(PathBuf::from(home))
}

pub fn expand_user_path(raw: &str, cwd: &Path, home: &Path) -> PathBuf {
    if raw == "~" {
        home.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/") {
        home.join(rest)
    } else {
        let p = Path::new(raw);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            cwd.join(p)
        }
    }
}

/// Atomically writes `bytes` to `path` using a sibling temp file + rename.
/// Existing symlinks at `path` are replaced rather than mutating their targets.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;

    let mut tmp = tempfile::Builder::new()
        .prefix(".agentfiles-tmp-")
        .tempfile_in(parent)
        .with_context(|| format!("creating temp file in {}", parent.display()))?;
    tmp.write_all(bytes)
        .with_context(|| format!("writing temp file for {}", path.display()))?;
    tmp.flush()
        .with_context(|| format!("flushing temp file for {}", path.display()))?;
    tmp.persist(path)
        .map_err(|err| err.error)
        .with_context(|| format!("persisting {}", path.display()))?;
    Ok(())
}

pub fn validate_name(name: &str, kind: &str) -> Result<()> {
    if name.is_empty() {
        bail!("{kind} name cannot be empty");
    }
    if name.starts_with('.') {
        bail!("{kind} name '{name}' cannot start with '.'");
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        bail!("{kind} name '{name}' cannot contain path separators or '..'");
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        bail!("{kind} name '{name}' must contain only ASCII letters, digits, '-', '_', or '.'");
    }
    Ok(())
}

pub fn is_denied_name(name: &str) -> bool {
    DENY_FILES.contains(&name) || DENY_SUFFIXES.iter().any(|suffix| name.ends_with(suffix))
}

pub fn is_denied_dir(name: &str) -> bool {
    DENY_DIRS.contains(&name)
}

pub fn is_denied_rel(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    is_denied_name(name) || rel.split('/').any(is_denied_dir)
}

/// Remove a file, symlink (including dangling symlinks), or directory if present.
/// Returns `true` if something existed and was removed.
pub fn remove_path_if_exists(path: &Path) -> Result<bool> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err).with_context(|| format!("inspecting {}", path.display())),
    };
    if meta.file_type().is_symlink() || meta.is_file() {
        fs::remove_file(path).with_context(|| format!("removing {}", path.display()))?;
    } else {
        fs::remove_dir_all(path).with_context(|| format!("removing {}", path.display()))?;
    }
    Ok(true)
}

pub fn path_exists_or_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Copy a directory into `dst` cleanly via a staging directory and atomic swap,
/// skipping denied files/dirs and symlinks. Returns the number of files copied.
pub fn copy_dir_clean(src: &Path, dst: &Path) -> Result<usize> {
    if !src.is_dir() {
        bail!("{} is not a directory", src.display());
    }
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;

    let staging = tempfile::Builder::new()
        .prefix(".agentfiles-stage-")
        .tempdir_in(parent)
        .with_context(|| format!("creating staging dir in {}", parent.display()))?;

    let mut count = 0usize;
    let walker = WalkDir::new(src)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            !(entry.file_type().is_dir() && is_denied_dir(&name))
        });

    for entry in walker {
        let entry = entry.with_context(|| format!("walking {}", src.display()))?;
        if entry.depth() == 0 {
            continue;
        }
        let rel_path = entry
            .path()
            .strip_prefix(src)
            .context("computing relative path")?;
        let rel = rel_path.to_string_lossy().replace('\\', "/");

        if entry.file_type().is_symlink() {
            eprintln!("warning: skipping symlink {}", entry.path().display());
            continue;
        }
        if entry.file_type().is_dir() {
            continue;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        if is_denied_rel(&rel) {
            continue;
        }

        let target = staging.path().join(rel_path);
        if let Some(target_parent) = target.parent() {
            fs::create_dir_all(target_parent)?;
        }
        let bytes = fs::read(entry.path())
            .with_context(|| format!("reading {}", entry.path().display()))?;
        fs::write(&target, &bytes).with_context(|| format!("writing {}", target.display()))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let src_mode = entry.metadata()?.permissions().mode();
            if src_mode & 0o111 != 0 {
                let mut perms = fs::metadata(&target)?.permissions();
                perms.set_mode(perms.mode() | (src_mode & 0o111));
                fs::set_permissions(&target, perms)?;
            }
        }
        count += 1;
    }

    if count == 0 {
        bail!("{} contains no copyable files", src.display());
    }

    remove_path_if_exists(dst)?;
    fs::rename(staging.path(), dst).with_context(|| {
        format!(
            "moving staged directory {} to {}",
            staging.path().display(),
            dst.display()
        )
    })?;
    let _ = staging.keep();
    Ok(count)
}

/// Collect relative paths and bytes for all non-denied regular files in `root`.
pub fn collect_clean_files(root: &Path) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut out = BTreeMap::new();
    if !root.is_dir() {
        return Ok(out);
    }

    let walker = WalkDir::new(root)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let name = entry.file_name().to_string_lossy();
            !(entry.file_type().is_dir() && is_denied_dir(&name))
        });

    for entry in walker {
        let entry = entry.with_context(|| format!("walking {}", root.display()))?;
        if entry.depth() == 0 || entry.file_type().is_symlink() || !entry.file_type().is_file() {
            continue;
        }
        let rel_path = entry
            .path()
            .strip_prefix(root)
            .context("computing relative path")?;
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        if is_denied_rel(&rel) {
            continue;
        }
        let bytes = fs::read(entry.path())
            .with_context(|| format!("reading {}", entry.path().display()))?;
        out.insert(rel, bytes);
    }
    Ok(out)
}

/// Computes a lowercase SHA-256 hex digest of `bytes`.
pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    finalize_sha256_hex(hasher)
}

/// Computes a deterministic SHA-256 hex digest over sorted relative paths and file bytes.
pub fn hash_clean_files(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = Sha256::new();
    for (rel, bytes) in files {
        hasher.update((rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    finalize_sha256_hex(hasher)
}

fn finalize_sha256_hex(hasher: Sha256) -> String {
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_user_path_handles_tilde_relative_and_absolute() {
        let home = Path::new("/Users/alice");
        let cwd = Path::new("/Users/alice/work");
        assert_eq!(expand_user_path("~", cwd, home), home);
        assert_eq!(
            expand_user_path("~/.agents/AGENTS.md", cwd, home),
            home.join(".agents/AGENTS.md")
        );
        assert_eq!(expand_user_path("./foo", cwd, home), cwd.join("./foo"));
        assert_eq!(
            expand_user_path("/tmp/bar", cwd, home),
            Path::new("/tmp/bar")
        );
    }

    #[test]
    fn validate_name_checks_safety() {
        assert!(validate_name("context7", "MCP").is_ok());
        assert!(validate_name("agent-desktop", "skill").is_ok());
        assert!(validate_name("my_tool.v1", "skill").is_ok());
        assert!(validate_name("", "skill").is_err());
        assert!(validate_name(".hidden", "skill").is_err());
        assert!(validate_name("../escape", "skill").is_err());
        assert!(validate_name("a/b", "skill").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_replaces_symlink_without_mutating_target() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target.md");
        let link = tmp.path().join("link.md");
        fs::write(&target, b"original").unwrap();
        symlink(&target, &link).unwrap();

        write_atomic(&link, b"replaced").unwrap();
        assert!(
            !fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read(&link).unwrap(), b"replaced");
        assert_eq!(fs::read(&target).unwrap(), b"original");
    }

    #[test]
    fn copy_dir_clean_skips_denied_and_compares_equal() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir_all(src.join(".git")).unwrap();
        fs::create_dir_all(src.join("scripts")).unwrap();
        fs::write(src.join("SKILL.md"), "---\nname: demo\n---\n").unwrap();
        fs::write(src.join("scripts/run.sh"), "#!/bin/sh\necho hi\n").unwrap();
        fs::write(src.join("scripts/uv.lock"), "version = 1\n").unwrap();
        fs::write(src.join(".DS_Store"), "junk").unwrap();
        fs::write(src.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();

        let copied = copy_dir_clean(&src, &dst).unwrap();
        assert_eq!(copied, 3);
        assert!(dst.join("scripts/uv.lock").is_file());
        assert!(!dst.join(".DS_Store").exists());
        assert!(!dst.join(".git").exists());
        assert_eq!(
            collect_clean_files(&src).unwrap(),
            collect_clean_files(&dst).unwrap()
        );
    }

    #[test]
    fn hash_clean_files_is_deterministic_and_ignores_denied() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        fs::create_dir_all(a.join(".git")).unwrap();
        fs::create_dir_all(&b).unwrap();

        fs::write(a.join("SKILL.md"), "hello").unwrap();
        fs::write(a.join(".DS_Store"), "junk-a").unwrap();
        fs::write(a.join(".git/HEAD"), "ref").unwrap();
        fs::write(b.join("SKILL.md"), "hello").unwrap();

        let ha = hash_clean_files(&collect_clean_files(&a).unwrap());
        let hb = hash_clean_files(&collect_clean_files(&b).unwrap());
        assert_eq!(ha, hb);
        assert_eq!(ha.len(), 64);

        fs::write(b.join("SKILL.md"), "changed").unwrap();
        assert_ne!(ha, hash_clean_files(&collect_clean_files(&b).unwrap()));

        let m1 = BTreeMap::from([("a.txt".into(), b"hi".to_vec())]);
        let m2 = BTreeMap::from([("b.txt".into(), b"hi".to_vec())]);
        assert_ne!(hash_clean_files(&m1), hash_clean_files(&m2));
    }

    #[test]
    fn hash_bytes_is_deterministic_and_sensitive() {
        let a = hash_bytes(b"hello world\n");
        let b = hash_bytes(b"hello world\n");
        let c = hash_bytes(b"hello world!\n");
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert_ne!(a, c);
        assert_ne!(hash_bytes(b""), a);
    }
}
