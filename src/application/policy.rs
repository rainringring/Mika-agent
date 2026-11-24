//! 为工具标注操作影响，并用会话的权限和撤回要求决定执行、确认或拒绝。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::file_intent::{latest_user_request, standalone_html_delivery};
use crate::{
    agent::ExecutionContext,
    tool::{Tool, ToolBox},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    ReadOnly,
    #[default]
    #[serde(alias = "ask", alias = "workspace_write", alias = "workspace_extended")]
    WorkspaceApproval,
    FullAccess,
}

#[derive(Clone, Copy)]
pub struct DesktopPolicy {
    pub permission: PermissionMode,
    pub reversible_only: bool,
}

#[derive(Clone, Copy)]
enum Effect {
    Query,
    Sandbox,
    Workspace,
    Launch,
    External,
    Native,
    Unknown,
}

fn effect(name: &str) -> Effect {
    match name {
        "read_file" | "read_media" | "list_files" | "calculator" | "web_search"
        | "github_stars" | "wiki_summary" | "list_expenses" | "get_expense"
        | "summarize_expenses" | "create_tasks" | "reflection" | "load_skill" | "recall_memory"
        | "transfer_to_agent" | "final_answer" => Effect::Query,
        "execute_python" | "bash_tool" | "upload_file" => Effect::Sandbox,
        "write_file" | "delete_files" | "export_sandbox_file" => Effect::Workspace,
        "unzip_file" | "open_browser" | "read_audio" | "add_expense" | "update_expense"
        | "delete_expense" => Effect::External,
        "open_wechat" | "open_desktop_app" => Effect::Launch,
        "execute_host_powershell" => Effect::Native,
        _ => Effect::Unknown,
    }
}

impl DesktopPolicy {
    pub fn allows(self, name: &str) -> bool {
        match effect(name) {
            Effect::Query | Effect::Sandbox | Effect::Launch => true,
            Effect::Workspace => self.permission != PermissionMode::ReadOnly,
            Effect::External => {
                !self.reversible_only && self.permission != PermissionMode::ReadOnly
            }
            Effect::Native => {
                !self.reversible_only && self.permission == PermissionMode::FullAccess
            }
            Effect::Unknown => false,
        }
    }

    fn requires_confirmation(self, name: &str, tool_requires_confirmation: bool) -> bool {
        match effect(name) {
            Effect::Sandbox | Effect::Workspace => self.permission != PermissionMode::FullAccess,
            Effect::External | Effect::Native | Effect::Launch => true,
            Effect::Query => tool_requires_confirmation,
            Effect::Unknown => true,
        }
    }

    // 将有权使用的工具交给模型，每项工具再通过统一包装决定确认要求和执行前检查。
    pub(super) fn apply(self, tools: ToolBox) -> ToolBox {
        tools
            .into_iter()
            .filter(|(name, _)| self.allows(name))
            .map(|(name, tool)| {
                let wrapped: Box<dyn Tool> = Box::new(PolicyTool { policy: self, tool });
                (name, wrapped)
            })
            .collect()
    }
}

struct PolicyTool {
    policy: DesktopPolicy,
    tool: Box<dyn Tool>,
}

#[async_trait::async_trait]
impl Tool for PolicyTool {
    fn name(&self) -> &str {
        self.tool.name()
    }
    fn description(&self) -> &str {
        self.tool.description()
    }
    fn parameters(&self) -> Value {
        self.tool.parameters()
    }
    fn check_context(&self, context: &ExecutionContext) -> anyhow::Result<()> {
        if (matches!(effect(self.name()), Effect::Sandbox) || self.name() == "export_sandbox_file")
            && self.policy.allows("write_file")
            && latest_user_request(context).is_some_and(standalone_html_delivery)
        {
            anyhow::bail!("本轮请求是直接交付单文件 HTML，请使用 write_file。");
        }
        self.tool.check_context(context)
    }
    fn completion_receipt(&self, arguments: &Value, context: &ExecutionContext) -> Option<String> {
        self.tool.completion_receipt(arguments, context)
    }
    fn direct_arguments(&self, context: &ExecutionContext) -> Option<Value> {
        self.tool.direct_arguments(context)
    }
    fn requires_confirmation(&self) -> bool {
        self.policy
            .requires_confirmation(self.name(), self.tool.requires_confirmation())
    }
    fn requires_confirmation_for(&self, arguments: &Value) -> bool {
        self.policy
            .requires_confirmation(self.name(), self.tool.requires_confirmation_for(arguments))
    }
    fn get_confirmation_message(&self, arguments: &Value) -> String {
        self.tool.get_confirmation_message(arguments)
    }
    async fn prepare_confirmation(
        &self,
        arguments: Value,
        context: &ExecutionContext,
    ) -> anyhow::Result<(Value, String)> {
        self.tool.prepare_confirmation(arguments, context).await
    }
    async fn execute(&self, arguments: &str, context: &ExecutionContext) -> anyhow::Result<String> {
        self.tool.execute(arguments, context).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_keep_sandbox_separate_from_host_effects() {
        for permission in [
            PermissionMode::ReadOnly,
            PermissionMode::WorkspaceApproval,
            PermissionMode::FullAccess,
        ] {
            let policy = DesktopPolicy {
                permission,
                reversible_only: true,
            };
            assert!(policy.allows("execute_python"));
            assert_eq!(
                policy.allows("export_sandbox_file"),
                permission != PermissionMode::ReadOnly
            );
            assert_eq!(
                policy.requires_confirmation("execute_python", true),
                permission != PermissionMode::FullAccess
            );
            assert!(!policy.allows("execute_host_powershell"));
        }
        let full = DesktopPolicy {
            permission: PermissionMode::FullAccess,
            reversible_only: false,
        };
        assert!(full.allows("execute_host_powershell"));
        assert!(full.requires_confirmation("execute_host_powershell", false));
        assert!(!full.requires_confirmation("delete_files", true));
    }

    #[test]
    fn legacy_write_modes_migrate_to_workspace_approval() {
        for legacy in ["ask", "workspace_write", "workspace_extended"] {
            assert_eq!(
                serde_json::from_value::<PermissionMode>(Value::String(legacy.into())).unwrap(),
                PermissionMode::WorkspaceApproval
            );
        }
    }
}
