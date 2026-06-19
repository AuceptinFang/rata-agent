use std::path::Path;

use anyhow::{Context, Result, bail};
use mlua::{Lua, Table, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    pub model: ModelConfig,
    pub memory: MemoryConfig,
    pub heartbeat: HeartbeatConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelConfig {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub timeout_seconds: u64,
    pub max_tokens: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryConfig {
    pub short_term_max_messages: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeartbeatConfig {
    pub enabled: bool,
    pub interval_seconds: u64,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            model: ModelConfig {
                base_url: "https://api.openai.com/v1".to_string(),
                api_key: String::new(),
                model: "gpt-4o-mini".to_string(),
                timeout_seconds: 120,
                max_tokens: None,
            },
            memory: MemoryConfig {
                short_term_max_messages: 30,
            },
            heartbeat: HeartbeatConfig {
                enabled: true,
                interval_seconds: 60,
            },
        }
    }
}

impl AppConfig {
    pub fn load_from_path(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let source = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read config file {}", path.display()))?;
        Self::load_from_lua_source(&source)
            .with_context(|| format!("failed to load config file {}", path.display()))
    }

    pub fn load_from_lua_source(source: &str) -> Result<Self> {
        let lua = Lua::new();
        let value: Value = lua.load(source).set_name("config.lua").eval()?;
        let Value::Table(table) = value else {
            bail!("config.lua must return a table");
        };

        let mut config = Self::default();

        if let Some(model) = optional_table(&table, "model")? {
            config.model.base_url =
                optional_string(&model, "base_url")?.unwrap_or(config.model.base_url);
            config.model.api_key =
                optional_string(&model, "api_key")?.unwrap_or(config.model.api_key);
            config.model.model = optional_string(&model, "name")?.unwrap_or(config.model.model);
            config.model.timeout_seconds =
                optional_u64(&model, "timeout_seconds")?.unwrap_or(config.model.timeout_seconds);
            config.model.max_tokens = optional_u32(&model, "max_tokens")?;
        }

        if let Some(memory) = optional_table(&table, "memory")? {
            config.memory.short_term_max_messages =
                optional_usize(&memory, "short_term_max_messages")?
                    .unwrap_or(config.memory.short_term_max_messages);
        }

        if let Some(heartbeat) = optional_table(&table, "heartbeat")? {
            config.heartbeat.enabled =
                optional_bool(&heartbeat, "enabled")?.unwrap_or(config.heartbeat.enabled);
            config.heartbeat.interval_seconds = optional_u64(&heartbeat, "interval_seconds")?
                .unwrap_or(config.heartbeat.interval_seconds);
        }

        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if self.model.base_url.trim().is_empty() {
            bail!("model.base_url cannot be empty");
        }
        if self.model.api_key.trim().is_empty() {
            bail!("model.api_key cannot be empty; set it in config.lua");
        }
        if self.model.model.trim().is_empty() {
            bail!("model.name cannot be empty");
        }
        if self.memory.short_term_max_messages == 0 {
            bail!("memory.short_term_max_messages must be greater than zero");
        }
        if self.heartbeat.interval_seconds == 0 {
            bail!("heartbeat.interval_seconds must be greater than zero");
        }
        Ok(())
    }
}

fn optional_table<'lua>(table: &Table<'lua>, key: &str) -> Result<Option<Table<'lua>>> {
    match table.get::<_, Value>(key)? {
        Value::Nil => Ok(None),
        Value::Table(value) => Ok(Some(value)),
        _ => bail!("{key} must be a table"),
    }
}

fn optional_string(table: &Table, key: &str) -> Result<Option<String>> {
    match table.get::<_, Value>(key)? {
        Value::Nil => Ok(None),
        Value::String(value) => Ok(Some(value.to_str()?.to_string())),
        _ => bail!("{key} must be a string"),
    }
}

fn optional_bool(table: &Table, key: &str) -> Result<Option<bool>> {
    match table.get::<_, Value>(key)? {
        Value::Nil => Ok(None),
        Value::Boolean(value) => Ok(Some(value)),
        _ => bail!("{key} must be a boolean"),
    }
}

fn optional_u64(table: &Table, key: &str) -> Result<Option<u64>> {
    match table.get::<_, Value>(key)? {
        Value::Nil => Ok(None),
        Value::Integer(value) if value >= 0 => Ok(Some(value as u64)),
        _ => bail!("{key} must be a non-negative integer"),
    }
}

fn optional_u32(table: &Table, key: &str) -> Result<Option<u32>> {
    optional_u64(table, key)?
        .map(|value| value.try_into().context("integer out of u32 range"))
        .transpose()
}

fn optional_usize(table: &Table, key: &str) -> Result<Option<usize>> {
    optional_u64(table, key)?
        .map(|value| value.try_into().context("integer out of usize range"))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_lua_config_with_defaults() {
        let config = AppConfig::load_from_lua_source(
            r#"
            return {
                model = {
                    base_url = "https://api.deepseek.com/v1",
                    api_key = "test-api-key",
                    name = "deepseek-chat",
                },
                memory = {
                    short_term_max_messages = 12,
                },
            }
            "#,
        )
        .unwrap();

        assert_eq!(config.model.base_url, "https://api.deepseek.com/v1");
        assert_eq!(config.model.api_key, "test-api-key");
        assert_eq!(config.model.model, "deepseek-chat");
        assert_eq!(config.memory.short_term_max_messages, 12);
        assert!(config.heartbeat.enabled);
    }
}
