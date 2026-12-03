use std::path::Path;

/// Renders the `{{HOME}}` placeholder and the reverse.
#[derive(Debug, Clone, Default)]
pub struct Renderer {
    home: String,
}

impl Renderer {
    pub fn new(home: &Path) -> Self {
        Self {
            home: home.to_string_lossy().to_string(),
        }
    }

    pub fn render(&self, bytes: &[u8]) -> Vec<u8> {
        let Ok(text) = std::str::from_utf8(bytes) else {
            return bytes.to_vec();
        };
        text.replace("{{HOME}}", &self.home).into_bytes()
    }

    pub fn reverse(&self, bytes: &[u8]) -> Vec<u8> {
        let Ok(text) = std::str::from_utf8(bytes) else {
            return bytes.to_vec();
        };
        if self.home.is_empty() {
            text.to_string().into_bytes()
        } else {
            text.replace(&self.home, "{{HOME}}").into_bytes()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn renderer() -> Renderer {
        Renderer::new(&PathBuf::from("/Users/me"))
    }

    #[test]
    fn render_expands_home() {
        let out = renderer().render(b"home={{HOME}}");
        assert_eq!(out, b"home=/Users/me");
    }

    #[test]
    fn reverse_round_trips() {
        let rendered = renderer().render(b"home={{HOME}}");
        assert_eq!(renderer().reverse(&rendered), b"home={{HOME}}");
    }

    #[test]
    fn unknown_placeholders_pass_through() {
        assert_eq!(renderer().render(b"token={{TOKEN}}"), b"token={{TOKEN}}");
        assert_eq!(
            renderer().reverse(b"token={{TOKEN}}"),
            b"token={{TOKEN}}"
        );
    }

    #[test]
    fn binary_is_untouched() {
        let bytes = [0u8, 159, 146, 150];
        assert_eq!(renderer().render(&bytes), bytes);
    }
}
