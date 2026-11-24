//! 连接 Agent 核心与具体应用，集中暴露团队配置、权限、文件意图和工作区操作。

pub mod file_intent;
mod policy;
mod settings;
mod team;
mod workspace;

pub use policy::{DesktopPolicy, PermissionMode};
pub use settings::{DesktopFeatures, ReasoningLevel, supports_reasoning_levels};
pub use team::{DesktopProfile, Member, Team};
pub(crate) use workspace::workspace_export;
pub use workspace::{
    MAX_ATTACHMENT_BYTES, MAX_ATTACHMENTS_BYTES, UndoAction, Workspace, WriteFileTool,
};
