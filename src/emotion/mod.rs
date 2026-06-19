use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

pub type SharedEmotion = Arc<Mutex<EmotionState>>;

/// 昼夜节律。只有潜意识 Agent 能切换它（通过 set_time 工具）。
/// 和情绪四元组一起持久化到 emotion.json，默认 Day；
/// 旧文件缺少该字段时 serde 向后兼容为 Day。
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TimeOfDay {
    #[default]
    Day,
    Night,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct EmotionState {
    pub energy: f32,
    pub boredom: f32,
    pub curiosity: f32,
    pub mood: f32,
    #[serde(default)]
    pub time: TimeOfDay,
}

impl EmotionState {
    pub fn neutral() -> Self {
        Self {
            energy: 50.0,
            boredom: 0.0,
            curiosity: 50.0,
            mood: 50.0,
            time: TimeOfDay::Day,
        }
    }

    pub fn load_json_file(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let source = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read emotion file {}", path.display()))?;
        Self::load_json_source(&source)
            .with_context(|| format!("failed to load emotion file {}", path.display()))
    }

    pub fn load_json_source(source: &str) -> Result<Self> {
        if source.trim().is_empty() {
            return Ok(Self::neutral());
        }

        let state = serde_json::from_str::<Self>(source).context("emotion.json must be JSON")?;
        Ok(state.normalized())
    }

    pub fn save_json_file(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        std::fs::write(path, self.to_json_source())
            .with_context(|| format!("failed to write emotion file {}", path.display()))
    }

    pub fn to_json_source(&self) -> String {
        serde_json::to_string_pretty(&self.normalized()).unwrap_or_else(|_| "{}".to_string()) + "\n"
    }

    pub fn normalized(mut self) -> Self {
        self.energy = self.energy.clamp(0.0, 100.0);
        self.boredom = self.boredom.clamp(0.0, 100.0);
        self.curiosity = self.curiosity.clamp(0.0, 100.0);
        self.mood = self.mood.clamp(0.0, 100.0);
        self
    }
}

impl Default for EmotionState {
    fn default() -> Self {
        Self::neutral()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_emotion_json() {
        let state = EmotionState::load_json_source(
            r#"
            {
                "energy": 100,
                "boredom": 10,
                "curiosity": 30,
                "mood": 80
            }
            "#,
        )
        .unwrap();

        assert_eq!(state.energy, 100.0);
        assert_eq!(state.boredom, 10.0);
        assert_eq!(state.curiosity, 30.0);
        assert_eq!(state.mood, 80.0);
        // 旧 emotion.json 没有 time 字段时向后兼容为 Day
        assert_eq!(state.time, TimeOfDay::Day);
    }

    #[test]
    fn loads_emotion_json_with_time() {
        let state = EmotionState::load_json_source(
            r#"
            {
                "energy": 12.0,
                "boredom": 5.0,
                "curiosity": 40.0,
                "mood": 30.0,
                "time": "night"
            }
            "#,
        )
        .unwrap();

        assert_eq!(state.time, TimeOfDay::Night);
    }

    #[test]
    fn serializes_emotion_json_with_time() {
        let source = EmotionState {
            energy: 20.0,
            boredom: 30.0,
            curiosity: 10.0,
            mood: 40.0,
            time: TimeOfDay::Night,
        }
        .to_json_source();

        assert!(source.contains("\"energy\": 20.0"));
        assert!(source.contains("\"boredom\": 30.0"));
        assert!(source.contains("\"curiosity\": 10.0"));
        assert!(source.contains("\"mood\": 40.0"));
        assert!(source.contains("\"time\": \"night\""));
        assert!(!source.contains("note"));
    }

    #[test]
    fn normalized_preserves_time() {
        let state = EmotionState {
            energy: 200.0,
            boredom: -10.0,
            curiosity: 50.0,
            mood: 50.0,
            time: TimeOfDay::Night,
        }
        .normalized();

        assert_eq!(state.energy, 100.0);
        assert_eq!(state.boredom, 0.0);
        // normalized 只 clamp 四个数值，不触碰 time
        assert_eq!(state.time, TimeOfDay::Night);
    }
}
