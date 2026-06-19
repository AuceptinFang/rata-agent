use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMetadata {
    pub name: String,
    pub path: PathBuf,
    pub description: String,
    pub content: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillRegistry {
    skills: Vec<SkillMetadata>,
}

impl SkillRegistry {
    pub fn from_skills(skills: impl IntoIterator<Item = SkillMetadata>) -> Self {
        let mut skills = skills.into_iter().collect::<Vec<_>>();
        skills.sort_by(|left, right| left.name.cmp(&right.name));
        Self { skills }
    }

    pub fn load_from_dir(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if !path.exists() {
            return Ok(Self::default());
        }

        let mut skills = Vec::new();
        load_skill_files(path, &mut skills)?;
        skills.sort_by(|left, right| left.name.cmp(&right.name));
        Ok(Self { skills })
    }

    pub fn skills(&self) -> &[SkillMetadata] {
        &self.skills
    }

    pub fn is_empty(&self) -> bool {
        self.skills.is_empty()
    }

    /// 按名称取某个 skill 的正文全文。
    ///
    /// 潜意识 Agent 在 day/night 阶段用它加载对应 skill 全文作系统提示词，
    /// 区别于主 Agent 只挂索引的 mounted_prompt。
    pub fn content_by_name(&self, name: &str) -> Option<&str> {
        self.skills
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.content.as_str())
    }

    pub fn mounted_prompt(&self) -> String {
        if self.skills.is_empty() {
            return String::new();
        }

        let mut prompt = String::from(
            "你可以使用本地的各种技能（Skills）来完成复杂的任务。\n\n\
当前环境已挂载以下技能，使用 `run_shell_command` 工具执行 `cat` 命令查看对应的 SKILL.md 文件来掌握具体方法：\n\n",
        );
        for (index, skill) in self.skills.iter().enumerate() {
            prompt.push_str(&format!(
                "{}. 路径: `{}`\n   名称: {}\n   描述: {}\n",
                index + 1,
                display_skill_path(&skill.path),
                skill.name,
                skill.description
            ));
        }
        prompt.push_str("\n当任务需要某个技能时，请先用 `run_shell_command` 执行 `cat <路径>/SKILL.md` 查看技能说明，再按其中说明行动。不要在不需要时加载技能全文。");
        prompt
    }
}

fn load_skill_files(dir: &Path, skills: &mut Vec<SkillMetadata>) -> Result<()> {
    for entry in
        std::fs::read_dir(dir).with_context(|| format!("failed to read {}", dir.display()))?
    {
        let entry = entry.with_context(|| format!("failed to read entry in {}", dir.display()))?;
        let path = entry.path();
        if path.is_dir() {
            load_skill_files(&path, skills)?;
            continue;
        }

        let Some(file_name) = path.file_name().and_then(|value| value.to_str()) else {
            continue;
        };
        if file_name != "SKILL.md" && file_name != "DESCRIPTION.md" {
            continue;
        }

        let content = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read skill {}", path.display()))?;
        let skill_dir = path.parent().unwrap_or(dir).to_path_buf();
        let fallback_name = skill_dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(file_name)
            .to_string();
        let parsed = parse_skill_document(&content, &fallback_name);
        skills.push(SkillMetadata {
            name: parsed.name,
            path: skill_dir,
            description: parsed.description,
            content: parsed.content,
        });
    }
    Ok(())
}

struct ParsedSkill {
    name: String,
    description: String,
    content: String,
}

fn parse_skill_document(content: &str, fallback_name: &str) -> ParsedSkill {
    let mut name = fallback_name.to_string();
    let mut description = first_non_empty_line(content)
        .unwrap_or(fallback_name)
        .to_string();
    let mut body = content.to_string();

    if content.trim_start().starts_with("---") {
        let mut lines = content.lines();
        let _ = lines.next();
        let mut metadata = Vec::new();
        let mut body_lines = Vec::new();
        let mut in_metadata = true;
        for line in lines {
            if in_metadata && line.trim() == "---" {
                in_metadata = false;
                continue;
            }
            if in_metadata {
                metadata.push(line);
            } else {
                body_lines.push(line);
            }
        }
        if !in_metadata {
            for line in metadata {
                if let Some((key, value)) = line.split_once(':') {
                    let value = value.trim().trim_matches('"').trim_matches('\'');
                    match key.trim() {
                        "name" if !value.is_empty() => name = value.to_string(),
                        "description" if !value.is_empty() => description = value.to_string(),
                        _ => {}
                    }
                }
            }
            body = body_lines.join("\n").trim().to_string();
        }
    }

    ParsedSkill {
        name,
        description,
        content: body,
    }
}

fn first_non_empty_line(content: &str) -> Option<&str> {
    content.lines().map(str::trim).find(|line| !line.is_empty())
}

fn display_skill_path(path: &Path) -> String {
    let value = path.display().to_string();
    if value.starts_with("./") || value.starts_with('/') {
        value
    } else {
        format!("./{value}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_skill_frontmatter() {
        let parsed = parse_skill_document(
            r#"---
name: spider-solitaire
description: play spider
---
# Body
"#,
            "fallback",
        );

        assert_eq!(parsed.name, "spider-solitaire");
        assert_eq!(parsed.description, "play spider");
        assert_eq!(parsed.content, "# Body");
    }

    #[test]
    fn builds_mounted_skill_prompt() {
        let registry = SkillRegistry::load_from_dir("skills").unwrap();
        let prompt = registry.mounted_prompt();

        assert!(prompt.contains("你可以使用本地的各种技能"));
        assert!(prompt.contains("路径: `./skills/spider_solitaire`"));
        assert!(prompt.contains("SKILL.md"));
    }
}
