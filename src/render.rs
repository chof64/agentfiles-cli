use anyhow::Result;
use std::collections::BTreeMap;
use std::path::Path;

/// Renders `{{HOME}}` and `{{NAME}}` placeholders and the reverse.
#[derive(Debug, Clone, Default)]
pub struct Renderer {
    home: String,
    secrets: BTreeMap<String, String>,
}

impl Renderer {
    pub fn new(home: &Path, secrets: BTreeMap<String, String>) -> Self {
        Self {
            home: home.to_string_lossy().to_string(),
            secrets,
        }
    }

    pub fn render(&self, bytes: &[u8]) -> Vec<u8> {
        let Ok(text) = std::str::from_utf8(bytes) else {
            return bytes.to_vec();
        };
        let mut out = text.replace("{{HOME}}", &self.home);
        for (name, value) in &self.secrets {
            out = out.replace(&format!("{{{{{name}}}}}"), value);
        }
        out.into_bytes()
    }

    pub fn reverse(&self, bytes: &[u8]) -> Vec<u8> {
        let Ok(text) = std::str::from_utf8(bytes) else {
            return bytes.to_vec();
        };
        let mut out = text.replace(&self.home, "{{HOME}}");
        for (name, value) in &self.secrets {
            if !value.is_empty() {
                out = out.replace(value, &format!("{{{{{name}}}}}"));
            }
        }
        out.into_bytes()
    }

    pub fn has_placeholder(bytes: &[u8]) -> bool {
        std::str::from_utf8(bytes)
            .map(|text| text.contains("{{"))
            .unwrap_or(false)
    }
}

/// Reads a gitignored `secrets.env` (`KEY=value` lines, `#` comments).
pub fn read_secrets(path: &Path) -> Result<BTreeMap<String, String>> {
    let mut secrets = BTreeMap::new();
    if !path.exists() {
        return Ok(secrets);
    }
    for line in std::fs::read_to_string(path)?.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            let key = key.trim();
            let value = value.trim().trim_matches('"').trim_matches('\'');
            if !key.is_empty() && !value.is_empty() {
                secrets.insert(key.to_string(), value.to_string());
            }
        }
    }
    Ok(secrets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn renderer() -> Renderer {
        let mut secrets = BTreeMap::new();
        secrets.insert("TOKEN".into(), "s3cret".into());
        Renderer::new(&PathBuf::from("/Users/me"), secrets)
    }

    #[test]
    fn render_expands_placeholders() {
        let out = renderer().render(b"home={{HOME}} token={{TOKEN}}");
        assert_eq!(out, b"home=/Users/me token=s3cret");
    }

    #[test]
    fn reverse_round_trips() {
        let rendered = renderer().render(b"home={{HOME}} token={{TOKEN}}");
        assert_eq!(
            renderer().reverse(&rendered),
            b"home={{HOME}} token={{TOKEN}}"
        );
    }

    #[test]
    fn binary_is_untouched() {
        let bytes = [0u8, 159, 146, 150];
        assert_eq!(renderer().render(&bytes), bytes);
    }

    #[test]
    fn placeholder_detection() {
        assert!(Renderer::has_placeholder(b"x={{TOKEN}}"));
        assert!(!Renderer::has_placeholder(b"x=plain"));
    }
}
