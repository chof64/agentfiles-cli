use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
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
        let mut out = if self.home.is_empty() {
            text.to_string()
        } else {
            text.replace(&self.home, "{{HOME}}")
        };
        let mut pairs: Vec<(&String, &String)> = self
            .secrets
            .iter()
            .filter(|(_, value)| !value.is_empty())
            .collect();
        pairs.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(b.0)));
        for (name, value) in pairs {
            out = out.replace(value, &format!("{{{{{name}}}}}"));
        }
        out.into_bytes()
    }

    pub fn secret_placeholders(bytes: &[u8]) -> BTreeSet<String> {
        let mut found = BTreeSet::new();
        let Ok(text) = std::str::from_utf8(bytes) else {
            return found;
        };
        let mut rest = text;
        while let Some(start) = rest.find("{{") {
            let after_open = &rest[start + 2..];
            let Some(end) = after_open.find("}}") else {
                break;
            };
            let inner = &after_open[..end];
            if inner.contains('{') {
                rest = &rest[start + 1..];
                continue;
            }
            if !inner.is_empty()
                && inner != "HOME"
                && inner
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                found.insert(inner.to_string());
            }
            rest = &after_open[end + 2..];
        }
        found
    }

    pub fn missing_secrets(&self, bytes: &[u8]) -> Vec<String> {
        Self::secret_placeholders(bytes)
            .into_iter()
            .filter(|name| !self.secrets.contains_key(name))
            .collect()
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
            let value = unquote(value.trim());
            if !key.is_empty() && !value.is_empty() {
                secrets.insert(key.to_string(), value.to_string());
            }
        }
    }
    Ok(secrets)
}

fn unquote(value: &str) -> &str {
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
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
    fn reverse_prefers_longest_secret_first() {
        let mut secrets = BTreeMap::new();
        secrets.insert("A".into(), "foo".into());
        secrets.insert("B".into(), "foobar".into());
        let r = Renderer::new(&PathBuf::from("/Users/me"), secrets);
        assert_eq!(r.reverse(b"val=foobar"), b"val={{B}}");
    }

    #[test]
    fn binary_is_untouched() {
        let bytes = [0u8, 159, 146, 150];
        assert_eq!(renderer().render(&bytes), bytes);
    }

    #[test]
    fn placeholder_detection() {
        assert_eq!(
            Renderer::secret_placeholders(
                b"h={{HOME}} m={{ matrix.os }} a={{TOKEN}} b={{API_KEY-1}} c={{{TOKEN}}}"
            ),
            BTreeSet::from(["API_KEY-1".to_string(), "TOKEN".to_string()])
        );
        assert!(Renderer::secret_placeholders(b"h={{HOME}} x=plain").is_empty());
        assert_eq!(
            renderer().missing_secrets(b"h={{HOME}} a={{TOKEN}} b={{MISSING}}"),
            vec!["MISSING".to_string()]
        );
    }

    #[test]
    fn read_secrets_parses_quotes_and_comments() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("secrets.env");
        assert!(read_secrets(&path).unwrap().is_empty());

        std::fs::write(
            &path,
            "# comment\n\nPLAIN=abc\nDOUBLE=\"xyz\"\nSINGLE='123'\nINNER=\"a'b'\"\nTRAIL=abc'\nEMPTY=\"\"\n",
        )
        .unwrap();

        let loaded = read_secrets(&path).unwrap();
        assert_eq!(loaded.get("PLAIN").map(String::as_str), Some("abc"));
        assert_eq!(loaded.get("DOUBLE").map(String::as_str), Some("xyz"));
        assert_eq!(loaded.get("SINGLE").map(String::as_str), Some("123"));
        assert_eq!(loaded.get("INNER").map(String::as_str), Some("a'b'"));
        assert_eq!(loaded.get("TRAIL").map(String::as_str), Some("abc'"));
        assert!(!loaded.contains_key("EMPTY"));
    }
}
