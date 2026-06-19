use crate::config::AppConfig;
use crate::emotion::EmotionState;
use crate::mcp::McpRegistry;
use crate::persona::Persona;
use crate::skill::SkillRegistry;
use crate::tool::ToolRegistry;

#[derive(Debug)]
pub struct HarnessState {
    pub config: AppConfig,
    pub tools: ToolRegistry,
    pub skills: SkillRegistry,
    pub persona: Persona,
    pub emotion: EmotionState,
    pub mcp: McpRegistry,
}

impl HarnessState {
    pub fn new(config: AppConfig, tools: ToolRegistry) -> Self {
        Self {
            config,
            tools,
            skills: SkillRegistry::default(),
            persona: Persona::default(),
            emotion: EmotionState::default(),
            mcp: McpRegistry::default(),
        }
    }

    pub fn with_skills(mut self, skills: SkillRegistry) -> Self {
        self.skills = skills;
        self
    }
}
