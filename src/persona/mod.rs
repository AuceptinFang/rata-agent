use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Persona {
    pub source_path: Option<PathBuf>,
    pub content: String,
}

impl Persona {
    pub fn from_text(content: impl Into<String>) -> Self {
        Self {
            source_path: None,
            content: content.into(),
        }
    }

    pub fn load_from_path(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read persona {}", path.display()))?;
        Ok(Self {
            source_path: Some(path.to_path_buf()),
            content,
        })
    }

    pub fn reload(&mut self) -> Result<()> {
        let path = self
            .source_path
            .as_ref()
            .context("persona does not have a source path")?;
        self.content = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read persona {}", path.display()))?;
        Ok(())
    }

    pub fn current_content(&self) -> String {
        if let Some(path) = &self.source_path
            && let Ok(content) = std::fs::read_to_string(path)
        {
            return content;
        }
        self.content.clone()
    }
}

impl Default for Persona {
    fn default() -> Self {
        Self::from_text("You are the main agent of rata-agent.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_content_reads_inline_persona() {
        let persona = Persona::from_text("direct style");

        assert_eq!(persona.current_content(), "direct style");
    }
}
