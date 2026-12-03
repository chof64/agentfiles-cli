use anyhow::{Context, Result};
use std::path::{Component, Path, PathBuf};

/// Files that belong to the repository itself and can never be sync items.
pub const REPO_ONLY: &[&str] = &[
    "README.md",
    ".dotfiles.toml",
    ".gitignore",
    "install.sh",
    "secrets.env.example",
    "secrets.env",
];

pub fn home() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home))
}

/// Resolve a CLI selector against `cwd` and return it relative to `home`.
///
/// The repository mirrors `$HOME`, so every item path is home-relative.
pub fn normalize(selector: &str, cwd: &Path, home: &Path) -> Result<String> {
    // `cwd` is physical, so compare against a physical home too.
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| lexical(home));
    let home = home.as_path();
    let cwd = std::fs::canonicalize(cwd).unwrap_or_else(|_| lexical(cwd));

    let expanded = if selector == "~" || selector.starts_with("~/") {
        home.join(selector[1..].trim_start_matches('/'))
    } else if Path::new(selector).is_absolute() {
        anyhow::bail!("{selector}: paths are relative to $HOME; absolute paths are not supported");
    } else {
        cwd.join(selector)
    };

    let resolved = lexical(&expanded);
    let relative = resolved.strip_prefix(home).map_err(|_| {
        anyhow::anyhow!(
            "{selector}: outside $HOME ({}), the repository mirrors $HOME",
            home.display()
        )
    })?;

    let relative = relative.to_string_lossy().replace('\\', "/");
    if relative.is_empty() || relative == "." {
        anyhow::bail!("{selector}: cannot target $HOME itself");
    }
    if relative == ".git" || relative.starts_with(".git/") {
        anyhow::bail!("{selector}: reserved repository path");
    }
    let top = relative.split('/').next().unwrap_or("");
    if REPO_ONLY.contains(&top) {
        anyhow::bail!("{selector}: reserved repository file");
    }
    if crate::sync::denied(&relative) {
        anyhow::bail!("{selector}: matches hard-deny list");
    }

    ensure_within_home(&resolved, home, selector)?;

    Ok(relative)
}

/// Verify that `path` and every existing ancestor or symlink target stays inside `home`.
pub(crate) fn ensure_within_home(path: &Path, home: &Path, label: &str) -> Result<()> {
    let Ok(real_home) = std::fs::canonicalize(home) else {
        return Ok(());
    };
    let lex_home = lexical(home);
    let lex_path = lexical(path);
    if !lex_path.starts_with(&lex_home) && !lex_path.starts_with(&real_home) {
        anyhow::bail!("{label}: resolves outside $HOME");
    }

    for anc in lex_path.ancestors() {
        match std::fs::symlink_metadata(anc) {
            Err(_) => {
                if anc == lex_home || anc == real_home {
                    break;
                }
            }
            Ok(_) => {
                if anc.exists() {
                    let real = std::fs::canonicalize(anc)?;
                    if !real.starts_with(&real_home) {
                        anyhow::bail!("{label}: resolves outside $HOME");
                    }
                    return Ok(());
                }
                let resolved_target = resolve_symlink_target(anc, &real_home, label, 16)?;
                if !resolved_target.starts_with(&real_home) {
                    anyhow::bail!("{label}: resolves outside $HOME");
                }
                return Ok(());
            }
        }
    }
    Ok(())
}

fn resolve_symlink_target(
    link_path: &Path,
    real_home: &Path,
    label: &str,
    remaining_hops: usize,
) -> Result<PathBuf> {
    if remaining_hops == 0 {
        anyhow::bail!("{label}: too many levels of symbolic links");
    }
    let raw_target = std::fs::read_link(link_path)?;
    let base = if raw_target.is_absolute() {
        raw_target
    } else {
        let parent = link_path.parent().unwrap_or(real_home);
        let real_parent = std::fs::canonicalize(parent).unwrap_or_else(|_| lexical(parent));
        real_parent.join(raw_target)
    };
    let lex_target = lexical(&base);

    for anc in lex_target.ancestors() {
        if std::fs::symlink_metadata(anc).is_err() {
            continue;
        }
        let resolved_anc = if anc.exists() {
            std::fs::canonicalize(anc)?
        } else {
            resolve_symlink_target(anc, real_home, label, remaining_hops - 1)?
        };
        let tail = lex_target.strip_prefix(anc).unwrap_or(Path::new(""));
        let final_lex = lexical(&resolved_anc.join(tail));
        if !final_lex.starts_with(real_home) {
            anyhow::bail!("{label}: resolves outside $HOME");
        }
        return Ok(final_lex);
    }

    if !lex_target.starts_with(real_home) {
        anyhow::bail!("{label}: resolves outside $HOME");
    }
    Ok(lex_target)
}

fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(name) => out.push(name),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> &'static Path {
        Path::new("/Users/me")
    }

    #[test]
    fn relative_to_home() {
        assert_eq!(normalize(".agents", home(), home()).unwrap(), ".agents");
    }

    #[test]
    fn nested_resolves_from_cwd() {
        let cwd = home().join("Developer/test");
        assert_eq!(
            normalize(".agents", &cwd, home()).unwrap(),
            "Developer/test/.agents"
        );
    }

    #[test]
    fn tilde_expands() {
        assert_eq!(
            normalize("~/.codex/config.toml", home(), home()).unwrap(),
            ".codex/config.toml"
        );
    }

    #[test]
    fn parent_escape_is_rejected() {
        assert!(normalize("../etc", home(), home()).is_err());
    }

    #[test]
    fn absolute_is_rejected() {
        assert!(normalize("/etc/passwd", home(), home()).is_err());
    }

    #[test]
    fn home_itself_is_rejected() {
        assert!(normalize(".", home(), home()).is_err());
        assert!(normalize("~", home(), home()).is_err());
    }

    #[test]
    fn repo_only_files_are_rejected() {
        assert!(normalize("README.md", home(), home()).is_err());
        assert!(normalize(".dotfiles.toml", home(), home()).is_err());
        assert!(normalize("secrets.env", home(), home()).is_err());
        assert!(normalize(".git", home(), home()).is_err());
        assert!(normalize(".git/config", home(), home()).is_err());
    }

    #[test]
    fn denied_paths_are_rejected() {
        assert!(normalize(".codex/auth.json", home(), home()).is_err());
        assert!(normalize(".codex/sessions", home(), home()).is_err());
        assert!(normalize("foo.sqlite", home(), home()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escapes_are_rejected() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "x").unwrap();

        symlink(&outside, home.join("out")).unwrap();
        symlink(outside.join("secret.txt"), home.join("file_link")).unwrap();
        symlink(outside.join("missing"), home.join("dangling_out")).unwrap();
        symlink(home.join("missing_inside"), home.join("dangling_in")).unwrap();

        assert!(normalize("file_link", &home, &home).is_err());
        assert!(normalize("out/newfile", &home, &home).is_err());
        assert!(normalize("dangling_out", &home, &home).is_err());
        assert_eq!(
            normalize("dangling_in", &home, &home).unwrap(),
            "dangling_in"
        );
    }
}
