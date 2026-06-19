use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use mlua::{Function, Lua, Table, Value};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

use crate::mcp::McpRegistry;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: JsonValue,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCall {
    pub name: String,
    pub arguments: JsonValue,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOutput {
    pub name: String,
    pub content: String,
}

/// 原生工具的执行闭包。吃 JSON 参数，吐字符串结果。
///
/// 用于实现无法用 Lua 完成的工具——主要是操作 Rust 共享状态的工具
/// （如潜意识的 inject_prompt / set_emotion / set_time）。闭包通过捕获
/// `Arc<Mutex<...>>` 来访问共享状态，因此可克隆、可跨线程。
pub type NativeHandler = Arc<dyn Fn(&JsonValue) -> Result<String> + Send + Sync>;

/// 一个原生工具：定义（schema）+ 执行闭包。
#[derive(Clone)]
pub struct NativeTool {
    pub definition: ToolDefinition,
    pub handler: NativeHandler,
}

impl std::fmt::Debug for NativeTool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeTool")
            .field("definition", &self.definition)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
pub struct ToolRegistry {
    definitions: HashMap<String, ToolDefinition>,
    native: HashMap<String, NativeTool>,
    source_path: Option<PathBuf>,
    source: Option<String>,
    mcp: McpRegistry,
}

impl ToolRegistry {
    pub fn load_lua_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let source = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read tool registry {}", path.display()))?;
        let mut registry = Self::from_lua_source(&source)
            .with_context(|| format!("failed to load tool registry {}", path.display()))?;
        registry.source_path = Some(path.to_path_buf());
        Ok(registry)
    }

    pub fn from_lua_source(source: &str) -> Result<Self> {
        let definitions = load_lua_definitions_from_source(source)?;
        let mut registry = Self {
            definitions: HashMap::new(),
            native: HashMap::new(),
            source_path: None,
            source: Some(source.to_string()),
            mcp: McpRegistry::default(),
        };
        for definition in definitions {
            registry.register(definition)?;
        }
        Ok(registry)
    }

    pub fn register(&mut self, definition: ToolDefinition) -> Result<()> {
        if self.definitions.contains_key(&definition.name) {
            bail!("tool {} is already registered", definition.name);
        }
        self.definitions.insert(definition.name.clone(), definition);
        Ok(())
    }

    /// 注册一个原生工具。原生工具在 execute 时优先于 Lua 工具与 MCP 工具。
    ///
    /// 用于实现操作 Rust 共享状态的工具（潜意识的 inject_prompt /
    /// set_emotion / set_time 等），这类工具无法用纯 Lua 完成。
    ///
    /// 若与已有 Lua/MCP 工具同名，原生工具的 schema 会覆盖之（native 优先）。
    pub fn register_native(&mut self, tool: NativeTool) -> Result<()> {
        let name = tool.definition.name.clone();
        if self.native.contains_key(&name) {
            bail!("native tool {} is already registered", name);
        }
        // 覆盖同名 Lua/MCP 的 schema：native 优先，所以用 native 的定义。
        // （register 会拒绝重复，这里直接 insert 实现覆盖语义。）
        self.definitions.insert(name.clone(), tool.definition.clone());
        self.native.insert(name, tool);
        Ok(())
    }

    pub fn attach_mcp_registry(&mut self, mcp: McpRegistry) -> Result<()> {
        for tool in mcp.tools() {
            self.register(ToolDefinition {
                name: tool.public_name.clone(),
                description: format!("MCP {}: {}", tool.server_name, tool.description),
                parameters: tool.input_schema.clone(),
            })?;
        }
        self.mcp = mcp;
        Ok(())
    }

    pub fn definitions(&self) -> impl Iterator<Item = &ToolDefinition> {
        self.definitions.values()
    }

    pub fn get(&self, name: &str) -> Option<&ToolDefinition> {
        self.definitions.get(name)
    }

    pub fn execute(&self, call: &ToolCall) -> Result<ToolOutput> {
        // 优先级：原生工具 > MCP 工具 > Lua 工具。
        if let Some(tool) = self.native.get(&call.name) {
            let content = (tool.handler)(&call.arguments)
                .with_context(|| format!("native tool {} failed", call.name))?;
            return Ok(ToolOutput {
                name: call.name.clone(),
                content,
            });
        }

        if self.mcp.has_tool(&call.name) {
            let content = self
                .mcp
                .call_tool(&call.name, call.arguments.clone())
                .with_context(|| format!("MCP tool {} failed", call.name))?;
            return Ok(ToolOutput {
                name: call.name.clone(),
                content,
            });
        }

        let source = self.current_source()?;
        let lua = Lua::new();
        let value: Value = lua.load(&source).set_name("registry.lua").eval()?;
        let Value::Table(tools) = value else {
            bail!("registry.lua must return a list table");
        };

        for value in tools.sequence_values::<Value>() {
            let Value::Table(tool) = value? else {
                bail!("each tool entry must be a table");
            };
            let name = tool
                .get::<_, String>("name")
                .context("tool.name must be a string")?;
            if name != call.name {
                continue;
            }

            let execute = tool
                .get::<_, Function>("execute")
                .context("tool.execute must be a function")?;
            let input = call.arguments.to_string();
            let output = execute
                .call::<_, Value>(input)
                .with_context(|| format!("tool {} failed", call.name))?;
            return Ok(ToolOutput {
                name,
                content: lua_value_to_string(output)?,
            });
        }

        bail!("tool {} is not registered", call.name)
    }

    fn current_source(&self) -> Result<String> {
        if let Some(path) = &self.source_path {
            return std::fs::read_to_string(path)
                .with_context(|| format!("failed to read tool registry {}", path.display()));
        }
        self.source
            .clone()
            .context("tool registry does not have a Lua source")
    }
}

pub fn load_lua_definitions(path: impl AsRef<Path>) -> Result<Vec<ToolDefinition>> {
    let path = path.as_ref();
    let source = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read tool registry {}", path.display()))?;
    load_lua_definitions_from_source(&source)
        .with_context(|| format!("failed to load tool registry {}", path.display()))
}

pub fn load_lua_definitions_from_source(source: &str) -> Result<Vec<ToolDefinition>> {
    if source.trim().is_empty() {
        return Ok(Vec::new());
    }

    let lua = Lua::new();
    let value: Value = lua.load(source).set_name("registry.lua").eval()?;
    let Value::Table(tools) = value else {
        bail!("registry.lua must return a list table");
    };

    let mut definitions = Vec::new();
    for value in tools.sequence_values::<Value>() {
        let Value::Table(tool) = value? else {
            bail!("each tool entry must be a table");
        };
        definitions.push(extract_tool_definition(&tool)?);
    }
    Ok(definitions)
}

fn extract_tool_definition(table: &Table) -> Result<ToolDefinition> {
    let name = table
        .get::<_, String>("name")
        .context("tool.name must be a string")?;
    let description = table
        .get::<_, String>("description")
        .context("tool.description must be a string")?;
    let parameters = match table.get::<_, Value>("parameters")? {
        Value::Table(value) => lua_table_to_json(value)?,
        Value::Nil => serde_json::json!({ "type": "object", "properties": {} }),
        _ => bail!("tool.parameters must be a table"),
    };

    Ok(ToolDefinition {
        name,
        description,
        parameters,
    })
}

fn json_to_lua<'lua>(lua: &'lua Lua, value: &JsonValue) -> Result<Value<'lua>> {
    match value {
        JsonValue::Null => Ok(Value::Nil),
        JsonValue::Bool(value) => Ok(Value::Boolean(*value)),
        JsonValue::Number(value) => {
            if let Some(value) = value.as_i64() {
                Ok(Value::Integer(value))
            } else if let Some(value) = value.as_f64() {
                Ok(Value::Number(value))
            } else {
                bail!("JSON number cannot be represented in Lua")
            }
        }
        JsonValue::String(value) => Ok(Value::String(lua.create_string(value)?)),
        JsonValue::Array(values) => {
            let table = lua.create_table()?;
            for (index, value) in values.iter().enumerate() {
                table.set(index + 1, json_to_lua(lua, value)?)?;
            }
            Ok(Value::Table(table))
        }
        JsonValue::Object(values) => {
            let table = lua.create_table()?;
            for (key, value) in values {
                table.set(key.as_str(), json_to_lua(lua, value)?)?;
            }
            Ok(Value::Table(table))
        }
    }
}

fn lua_table_to_json(table: Table) -> Result<JsonValue> {
    let mut is_array = true;
    let mut max_index = 0usize;
    let mut entries = Vec::new();

    for pair in table.pairs::<Value, Value>() {
        let (key, value) = pair?;
        if let Value::Integer(index) = key {
            if index > 0 {
                max_index = max_index.max(index as usize);
            } else {
                is_array = false;
            }
        } else {
            is_array = false;
        }
        entries.push((key, value));
    }

    if is_array && max_index == entries.len() {
        let mut items = vec![JsonValue::Null; max_index];
        for (key, value) in entries {
            let Value::Integer(index) = key else {
                unreachable!();
            };
            items[index as usize - 1] = lua_value_to_json(value)?;
        }
        return Ok(JsonValue::Array(items));
    }

    let mut object = serde_json::Map::new();
    for (key, value) in entries {
        let key = match key {
            Value::String(value) => value.to_str()?.to_string(),
            Value::Integer(value) => value.to_string(),
            _ => bail!("lua table keys must be strings or integers"),
        };
        object.insert(key, lua_value_to_json(value)?);
    }
    Ok(JsonValue::Object(object))
}

fn lua_value_to_json(value: Value) -> Result<JsonValue> {
    match value {
        Value::Nil => Ok(JsonValue::Null),
        Value::Boolean(value) => Ok(JsonValue::Bool(value)),
        Value::Integer(value) => Ok(JsonValue::Number(value.into())),
        Value::Number(value) => serde_json::Number::from_f64(value)
            .map(JsonValue::Number)
            .context("lua number cannot be represented as JSON"),
        Value::String(value) => Ok(JsonValue::String(value.to_str()?.to_string())),
        Value::Table(value) => lua_table_to_json(value),
        _ => bail!("unsupported lua value in JSON schema"),
    }
}

fn lua_value_to_string(value: Value) -> Result<String> {
    match value {
        Value::String(value) => Ok(value.to_str()?.to_string()),
        Value::Nil => Ok("null".to_string()),
        value => Ok(serde_json::to_string_pretty(&lua_value_to_json(value)?)?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTRY: &str = r#"
        local function json_get_string(json, key)
            local _, value_start = json:find('"' .. key .. '"%s*:%s*"')
            if not value_start then
                return nil
            end
            local chars = {}
            local pos = value_start + 1
            while pos <= #json do
                local c = json:sub(pos, pos)
                if c == '\\' then
                    chars[#chars + 1] = json:sub(pos + 1, pos + 1)
                    pos = pos + 2
                elseif c == '"' then
                    break
                else
                    chars[#chars + 1] = c
                    pos = pos + 1
                end
            end
            return table.concat(chars)
        end

        return {
            {
                name = "echo",
                description = "Echo input",
                parameters = {
                    type = "object",
                    properties = {
                        text = { type = "string" },
                    },
                    required = { "text" },
                },
                execute = function(input)
                    return json_get_string(input, "text")
                end
            }
        }
    "#;

    #[test]
    fn loads_lua_tool_definitions() {
        let tools = load_lua_definitions_from_source(REGISTRY).unwrap();

        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "echo");
        assert_eq!(tools[0].parameters["required"][0], "text");
    }

    #[test]
    fn executes_lua_tool() {
        let registry = ToolRegistry::from_lua_source(REGISTRY).unwrap();
        let output = registry
            .execute(&ToolCall {
                name: "echo".to_string(),
                arguments: serde_json::json!({ "text": "hello" }),
            })
            .unwrap();

        assert_eq!(output.content, "hello");
    }

    #[test]
    fn loads_default_shell_tool() {
        let registry = ToolRegistry::load_lua_file("registry.lua").unwrap();

        let tool = registry.get("run_shell_command").unwrap();
        assert_eq!(tool.parameters["required"][0], "command");
    }

    #[test]
    fn executes_native_tool_over_lua() {
        // 同名时原生工具优先于 Lua 工具
        let mut registry = ToolRegistry::from_lua_source(REGISTRY).unwrap();
        registry
            .register_native(NativeTool {
                definition: ToolDefinition {
                    name: "echo".to_string(),
                    description: "native override".to_string(),
                    parameters: serde_json::json!({ "type": "object" }),
                },
                handler: Arc::new(|_| Ok("native-echo".to_string())),
            })
            .unwrap();

        let output = registry
            .execute(&ToolCall {
                name: "echo".to_string(),
                arguments: serde_json::json!({ "text": "hello" }),
            })
            .unwrap();

        assert_eq!(output.content, "native-echo");
        // 原生工具的 schema 也应出现在 definitions() 中暴露给 LLM
        assert!(registry.definitions().any(|d| d.name == "echo"));
    }
}
