use std::path::Path;

use anyhow::{Context, Result, bail};
use mlua::{Lua, Table, Value};

use crate::mcp::McpServerConfig;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppConfig {
    pub model: ModelConfig,
    pub memory: MemoryConfig,
    pub heartbeat: HeartbeatConfig,
    pub mcp: McpConfig,
    pub network: NetworkConfig,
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpConfig {
    pub servers: Vec<McpServerConfig>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkConfig {
    pub host: String,
    pub port: u16,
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
            mcp: McpConfig::default(),
            network: NetworkConfig {
                host: "127.0.0.1".to_string(),
                port: 8787,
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

        // model 配置，
        if let Some(model) = optional_table(&table, "model")? {
            config.model.base_url =
                optional_string(&model, "base_url")?.unwrap_or(config.model.base_url);
            config.model.api_key =
                optional_string(&model, "api_key")?.unwrap_or(config.model.api_key);
            config.model.model = optional_string(&model, "name")?.unwrap_or(config.model.model);
            config.model.timeout_seconds =
                optional_u64(&model, "timeout_seconds")?.unwrap_or(config.model.timeout_seconds);
            config.model.max_tokens = optional_u32(&model, "max_tokens")?; // 什么乱七八糟的，无效设计，找时间删了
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

        if let Some(mcp) = optional_table(&table, "mcp")?
            && let Some(servers) = optional_table(&mcp, "servers")?
        {
            config.mcp.servers = parse_mcp_servers(&servers)?;
        }

        if let Some(network) = optional_table(&table, "network")? {
            config.network.host = optional_string(&network, "host")?.unwrap_or(config.network.host);
            config.network.port = optional_u16(&network, "port")?.unwrap_or(config.network.port);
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
        if self.network.host.trim().is_empty() {
            bail!("network.host cannot be empty");
        }
        if self.network.port == 0 {
            bail!("network.port must be greater than zero");
        }
        for server in &self.mcp.servers {
            if server.name.trim().is_empty() {
                bail!("mcp.servers[].name cannot be empty");
            }
            if server.command.trim().is_empty() {
                bail!("mcp.servers[].command cannot be empty");
            }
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

fn optional_u16(table: &Table, key: &str) -> Result<Option<u16>> {
    optional_u64(table, key)?
        .map(|value| value.try_into().context("integer out of u16 range"))
        .transpose()
}

fn optional_usize(table: &Table, key: &str) -> Result<Option<usize>> {
    optional_u64(table, key)?
        .map(|value| value.try_into().context("integer out of usize range"))
        .transpose()
}

fn parse_mcp_servers(table: &Table) -> Result<Vec<McpServerConfig>> {
    let mut servers = Vec::new();
    for value in table.clone().sequence_values::<Value>() {
        let Value::Table(server) = value? else {
            bail!("each mcp.servers entry must be a table");
        };
        let name = required_string(&server, "name")?;
        let command = required_string(&server, "command")?;
        let args = optional_string_list(&server, "args")?.unwrap_or_default();
        servers.push(McpServerConfig {
            name,
            command,
            args,
        });
    }
    Ok(servers)
}

fn required_string(table: &Table, key: &str) -> Result<String> {
    optional_string(table, key)?.with_context(|| format!("{key} must be provided"))
}

fn optional_string_list(table: &Table, key: &str) -> Result<Option<Vec<String>>> {
    match table.get::<_, Value>(key)? {
        Value::Nil => Ok(None),
        Value::Table(values) => {
            let mut output = Vec::new();
            for value in values.sequence_values::<Value>() {
                let Value::String(value) = value? else {
                    bail!("{key} entries must be strings");
                };
                output.push(value.to_str()?.to_string());
            }
            Ok(Some(output))
        }
        _ => bail!("{key} must be a list table"),
    }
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

    #[test]
    fn loads_mcp_servers() {
        let config = AppConfig::load_from_lua_source(
            r#"
            return {
                model = {
                    base_url = "https://api.deepseek.com/v1",
                    api_key = "test-api-key",
                    name = "deepseek-chat",
                },
                mcp = {
                    servers = {
                        {
                            name = "spider",
                            command = "../spider-solitaire/target/debug/spider-solitaire",
                            args = { "--mcp", "--no-ui", "--mcp-primary" },
                        },
                    },
                },
            }
            "#,
        )
        .unwrap();

        assert_eq!(config.mcp.servers.len(), 1);
        assert_eq!(config.mcp.servers[0].name, "spider");
        assert_eq!(
            config.mcp.servers[0].args,
            ["--mcp", "--no-ui", "--mcp-primary"]
        );
    }

    #[test]
    fn loads_network_config() {
        let config = AppConfig::load_from_lua_source(
            r#"
            return {
                model = {
                    api_key = "test-api-key",
                },
                network = {
                    host = "0.0.0.0",
                    port = 9000,
                },
            }
            "#,
        )
        .unwrap();

        assert_eq!(config.network.host, "0.0.0.0");
        assert_eq!(config.network.port, 9000);
    }
}
