use std::sync::Arc;

use color_eyre::eyre::{Result, WrapErr, eyre};
use rata_agent::config::AppConfig;
use rata_agent::emotion::EmotionState;
use rata_agent::llm::OAiClient;
use rata_agent::mcp::McpRegistry;
use rata_agent::network::{NetworkServerConfig, run_network_server, run_network_server_with_agent};
use rata_agent::persona::Persona;
use rata_agent::runtime::AgentRuntime;
use rata_agent::skill::SkillRegistry;
use rata_agent::tool::ToolRegistry;
use rata_agent::ui::App;

fn main() -> Result<()> {
    color_eyre::install()?;

    let network_mode = std::env::args().any(|arg| arg == "--network");
    let config = AppConfig::load_from_path("config.lua")
        .map_err(|error| eyre!("failed to load config.lua: {}", error_chain(&error)))?;
    let mut tools = ToolRegistry::load_lua_file("registry.lua")
        .map_err(|error| eyre!("failed to load registry.lua: {}", error_chain(&error)))?;
    if !config.mcp.servers.is_empty() {
        let mcp = McpRegistry::connect_stdio_servers(&config.mcp.servers)
            .map_err(|error| eyre!("failed to connect MCP servers: {}", error_chain(&error)))?;
        tools
            .attach_mcp_registry(mcp)
            .map_err(|error| eyre!("failed to register MCP tools: {}", error_chain(&error)))?;
    }
    let emotion = EmotionState::load_json_file("emotion.json")
        .map_err(|error| eyre!("failed to load emotion.json: {}", error_chain(&error)))?;
    let persona = Persona::load_from_path("persona.md")
        .map_err(|error| eyre!("failed to load persona.md: {}", error_chain(&error)))?;
    let skills = SkillRegistry::load_from_dir("skills")
        .map_err(|error| eyre!("failed to load skills: {}", error_chain(&error)))?;
    let skill_count = skills.skills().len();
    let llm = OAiClient::new(config.model.clone())
        .map_err(|error| eyre!("failed to create LLM client: {error}"))?;
    let status = format!(
        "Model: {} via {}. Tools: {}. Skills: {}. Persona loaded.",
        config.model.model,
        config.model.base_url,
        tools.definitions().count(),
        skill_count
    );
    let network_config = NetworkServerConfig {
        host: config.network.host.clone(),
        port: config.network.port,
    };
    let runtime = AgentRuntime::new_with_emotion_file(config, tools, llm, "emotion.json", emotion)
        .with_persona(persona)
        .with_skills(skills);

    if network_mode {
        println!(
            "rata-agent network mode listening on http://{}:{}",
            network_config.host, network_config.port
        );
        println!("OpenAI-compatible SSE endpoint: POST /v1/chat/completions");
        run_network_server(runtime, network_config)
            .map_err(|error| eyre!("network server failed: {error}"))?;
        return Ok(());
    }

    let runtime = Arc::new(runtime);
    {
        let runtime = runtime.clone();
        let network_config = network_config.clone();
        std::thread::spawn(move || {
            println!(
                "rata-agent network listener running with TUI on http://{}:{}",
                network_config.host, network_config.port
            );
            if let Err(error) = run_network_server_with_agent(runtime, network_config, false) {
                eprintln!("network listener stopped: {error:#}");
            }
        });
    }

    let executor = tokio::runtime::Runtime::new().wrap_err("failed to create Tokio runtime")?;

    ratatui::run(move |terminal| App::new(runtime, executor, status).run(terminal))
}

fn error_chain(error: &anyhow::Error) -> String {
    error
        .chain()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join(": ")
}
