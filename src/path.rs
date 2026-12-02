use anyhow::{Context, Result};
use std::path::{Component, Path, PathBuf};

/// Files that belong to the repository itself and can never be sync items.
pub const REPO_ONLY: &[&str] = &[
    "README.md",
    ".dotfiles.toml",
    ".gitignore",
    "install.sh",
    "secrets.env.example",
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
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let home = home.as_path();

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
    if REPO_ONLY.contains(&relative.as_str()) {
        anyhow::bail!("{selector}: reserved repository file");
    }

    if resolved.exists() {
        let real = std::fs::canonicalize(&resolved)?;
        let real_home = std::fs::canonicalize(home)?;
        if !real.starts_with(&real_home) {
            anyhow::bail!("{selector}: resolves outside $HOME");
        }
    }

    Ok(relative)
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
    }
}
