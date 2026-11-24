//! 定义桌面可配置功能和推理档位，并把档位映射到具体模型请求参数。

use serde::{Deserialize, Serialize};

use super::PermissionMode;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopFeatures {
    pub code: bool,
    pub skills: bool,
    pub memory: bool,
    pub audio: bool,
    pub permission: PermissionMode,
    pub reasoning: ReasoningLevel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningLevel {
    #[default]
    Default,
    Off,
    Low,
    High,
    Max,
}

impl ReasoningLevel {
    pub(super) fn api_value(self) -> Option<&'static str> {
        match self {
            Self::Default => None,
            Self::Off => Some("none"),
            Self::Low => Some("low"),
            Self::High => Some("high"),
            Self::Max => Some("max"),
        }
    }

    pub fn timeout_seconds(self) -> u64 {
        match self {
            Self::High => 300,
            Self::Max => 600,
            Self::Default => 300,
            _ => 180,
        }
    }
}

pub fn supports_reasoning_levels(model: &str) -> bool {
    matches!(
        model,
        "deepseek-flash" | "deepseek-v4-flash" | "deepseek-v4-pro"
    )
}

impl Default for DesktopFeatures {
    fn default() -> Self {
        Self {
            code: true,
            skills: true,
            memory: true,
            audio: false,
            permission: PermissionMode::WorkspaceApproval,
            reasoning: ReasoningLevel::Default,
        }
    }
}
