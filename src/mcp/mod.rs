use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result, bail};
use serde_json::{Value as JsonValue, json};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServerConfig {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct McpToolBinding {
    pub public_name: String,
    pub server_name: String,
    pub tool_name: String,
    pub description: String,
    pub input_schema: JsonValue,
}

#[derive(Default)]
pub struct McpRegistry {
    servers: Vec<McpServerConfig>,
    source_path: Option<PathBuf>,
    tools: HashMap<String, McpToolBinding>,
    clients: HashMap<String, Arc<Mutex<McpClient>>>,
}

impl std::fmt::Debug for McpRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpRegistry")
            .field("servers", &self.servers)
            .field("source_path", &self.source_path)
            .field("tools", &self.tools.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl McpRegistry {
    pub fn new(servers: impl IntoIterator<Item = McpServerConfig>) -> Self {
        Self {
            servers: servers.into_iter().collect(),
            source_path: None,
            tools: HashMap::new(),
            clients: HashMap::new(),
        }
    }

    pub fn connect_stdio_servers(servers: &[McpServerConfig]) -> Result<Self> {
        let mut registry = Self::new(servers.iter().cloned());
        for server in servers {
            registry.connect_stdio_server(server)?;
        }
        Ok(registry)
    }

    pub fn servers(&self) -> &[McpServerConfig] {
        &self.servers
    }

    pub fn source_path(&self) -> Option<&PathBuf> {
        self.source_path.as_ref()
    }

    pub fn tools(&self) -> impl Iterator<Item = &McpToolBinding> {
        self.tools.values()
    }

    pub fn call_tool(&self, public_name: &str, arguments: JsonValue) -> Result<String> {
        let binding = self
            .tools
            .get(public_name)
            .with_context(|| format!("MCP tool {public_name} is not registered"))?;
        let client = self
            .clients
            .get(&binding.server_name)
            .with_context(|| format!("MCP server {} is not connected", binding.server_name))?;
        let mut client = client.lock().map_err(|_| {
            anyhow::anyhow!("MCP server {} client lock is poisoned", binding.server_name)
        })?;
        client.call_tool(&binding.tool_name, arguments)
    }

    pub fn has_tool(&self, public_name: &str) -> bool {
        self.tools.contains_key(public_name)
    }

    fn connect_stdio_server(&mut self, server: &McpServerConfig) -> Result<()> {
        let mut client = McpClient::spawn(server)
            .with_context(|| format!("failed to start MCP server {}", server.name))?;
        client
            .initialize()
            .with_context(|| format!("failed to initialize MCP server {}", server.name))?;
        let tools = client
            .list_tools()
            .with_context(|| format!("failed to list MCP tools from {}", server.name))?;

        for tool in tools {
            if self.tools.contains_key(&tool.public_name) {
                bail!("MCP tool {} is already registered", tool.public_name);
            }
            self.tools.insert(tool.public_name.clone(), tool);
        }
        self.clients
            .insert(server.name.clone(), Arc::new(Mutex::new(client)));
        Ok(())
    }
}

struct McpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<std::process::ChildStdout>,
    next_id: u64,
    server_name: String,
}

impl McpClient {
    fn spawn(server: &McpServerConfig) -> Result<Self> {
        let mut child = Command::new(&server.command)
            .args(&server.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| {
                format!(
                    "failed to spawn `{}` with args {:?}",
                    server.command, server.args
                )
            })?;
        let stdin = child.stdin.take().context("MCP child stdin is missing")?;
        let stdout = child.stdout.take().context("MCP child stdout is missing")?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_id: 1,
            server_name: server.name.clone(),
        })
    }

    fn initialize(&mut self) -> Result<()> {
        self.request("initialize", json!({}))?;
        Ok(())
    }

    fn list_tools(&mut self) -> Result<Vec<McpToolBinding>> {
        let result = self.request("tools/list", json!({}))?;
        let tools = result
            .get("tools")
            .and_then(JsonValue::as_array)
            .context("MCP tools/list result.tools must be an array")?;
        tools
            .iter()
            .map(|tool| self.parse_tool_binding(tool))
            .collect()
    }

    fn call_tool(&mut self, name: &str, arguments: JsonValue) -> Result<String> {
        let result = self.request(
            "tools/call",
            json!({
                "name": name,
                "arguments": arguments,
            }),
        )?;
        extract_tool_text_result(&result)
    }

    fn request(&mut self, method: &str, params: JsonValue) -> Result<JsonValue> {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        serde_json::to_writer(&mut self.stdin, &request)?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;

        let mut line = String::new();
        loop {
            line.clear();
            let bytes = self.stdout.read_line(&mut line)?;
            if bytes == 0 {
                bail!("MCP server {} closed stdout", self.server_name);
            }
            if line.trim().is_empty() {
                continue;
            }
            let response: JsonValue = serde_json::from_str(&line)
                .with_context(|| format!("invalid JSON-RPC response from {}", self.server_name))?;
            if response.get("id").and_then(JsonValue::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = response.get("error") {
                let message = error
                    .get("message")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("MCP request failed");
                bail!("MCP {method} failed: {message}");
            }
            return response
                .get("result")
                .cloned()
                .context("JSON-RPC response is missing result");
        }
    }

    fn parse_tool_binding(&self, tool: &JsonValue) -> Result<McpToolBinding> {
        let tool_name = tool
            .get("name")
            .and_then(JsonValue::as_str)
            .context("MCP tool.name must be a string")?;
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        let input_schema = normalize_input_schema(tool.get("inputSchema").cloned());
        Ok(McpToolBinding {
            public_name: format!(
                "mcp_{}_{}",
                sanitize_name(&self.server_name),
                sanitize_name(tool_name)
            ),
            server_name: self.server_name.clone(),
            tool_name: tool_name.to_string(),
            description,
            input_schema,
        })
    }
}

fn normalize_input_schema(schema: Option<JsonValue>) -> JsonValue {
    let Some(JsonValue::Object(mut schema)) = schema else {
        return json!({ "type": "object", "properties": {} });
    };

    if schema.get("type").and_then(JsonValue::as_str) != Some("object") {
        schema.insert("type".to_string(), JsonValue::String("object".to_string()));
    }
    if !schema
        .get("properties")
        .is_some_and(|properties| properties.is_object())
    {
        schema.insert("properties".to_string(), json!({}));
    }

    JsonValue::Object(schema)
}

impl Drop for McpClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn extract_tool_text_result(result: &JsonValue) -> Result<String> {
    let content = result
        .get("content")
        .and_then(JsonValue::as_array)
        .context("MCP tools/call result.content must be an array")?;
    let text = content
        .iter()
        .filter(|item| item.get("type").and_then(JsonValue::as_str) == Some("text"))
        .filter_map(|item| item.get("text").and_then(JsonValue::as_str))
        .collect::<Vec<_>>()
        .join("\n");

    if result
        .get("isError")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false)
    {
        bail!(if text.trim().is_empty() {
            "MCP tool failed".to_string()
        } else {
            text
        });
    }

    Ok(text)
}

fn sanitize_name(name: &str) -> String {
    let mut output = String::new();
    for value in name.chars() {
        if value.is_ascii_alphanumeric() || value == '_' {
            output.push(value);
        } else {
            output.push('_');
        }
    }
    if output.is_empty() {
        "unnamed".to_string()
    } else {
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_mcp_tool_text() {
        let result = json!({
            "content": [
                { "type": "text", "text": "one" },
                { "type": "text", "text": "two" }
            ]
        });

        assert_eq!(extract_tool_text_result(&result).unwrap(), "one\ntwo");
    }

    #[test]
    fn normalizes_mcp_input_schema_for_llm_function_tools() {
        assert_eq!(
            normalize_input_schema(Some(JsonValue::Null)),
            json!({ "type": "object", "properties": {} })
        );
        assert_eq!(
            normalize_input_schema(Some(json!({
                "properties": {
                    "from": { "type": "integer" }
                },
                "required": ["from"]
            }))),
            json!({
                "type": "object",
                "properties": {
                    "from": { "type": "integer" }
                },
                "required": ["from"]
            })
        );
        assert_eq!(
            normalize_input_schema(Some(json!({
                "type": null,
                "properties": null
            }))),
            json!({ "type": "object", "properties": {} })
        );
    }

    #[test]
    fn sanitizes_public_tool_names() {
        assert_eq!(sanitize_name("spider-solitaire"), "spider_solitaire");
    }

    #[test]
    fn connects_to_spider_mcp_when_binary_exists() {
        let command = "../spider-solitaire/target/debug/spider-solitaire";
        if !std::path::Path::new(command).exists() {
            return;
        }

        let Ok(registry) = McpRegistry::connect_stdio_servers(&[McpServerConfig {
            name: "spider".to_string(),
            command: command.to_string(),
            args: vec![
                "--mcp".to_string(),
                "--no-ui".to_string(),
                "--mcp-primary".to_string(),
            ],
        }]) else {
            return;
        };

        assert!(registry.has_tool("mcp_spider_spider_observe"));
        assert!(registry.has_tool("mcp_spider_spider_legal_moves"));
        let output = registry
            .call_tool("mcp_spider_spider_legal_moves", json!({}))
            .unwrap();
        assert!(output.contains("legal_moves"));
    }
}
