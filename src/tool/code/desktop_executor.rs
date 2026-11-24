//! 为桌面端按需启动和复用 Podman 沙箱，并在执行器出现错误时释放当前实例。

use std::sync::Arc;

use tokio::sync::Mutex;

use crate::sandbox::{
    CodeExecutor, CommandResult, ExecutionResult, SandboxError, WorkspacePath,
    bridge::SandboxTool,
    podman::{PodmanConfig, PodmanSandbox},
};

pub(super) struct DesktopExecutor {
    config: PodmanConfig,
    tools: Vec<Arc<dyn SandboxTool>>,
    instance: Mutex<Option<PodmanSandbox>>,
    temporary: bool,
}

impl DesktopExecutor {
    pub(super) fn new(
        config: PodmanConfig,
        tools: Vec<Arc<dyn SandboxTool>>,
        temporary: bool,
    ) -> Self {
        Self {
            config,
            tools,
            instance: Mutex::new(None),
            temporary,
        }
    }

    async fn instance(
        &self,
    ) -> Result<tokio::sync::MutexGuard<'_, Option<PodmanSandbox>>, SandboxError> {
        let mut instance = self.instance.lock().await;
        if instance.is_none() {
            #[cfg(windows)]
            crate::sandbox::podman::ensure_machine(&self.config.binary).await?;
            let mut config = self.config.clone();
            if self.temporary {
                config.use_temporary_workspace()?;
            }
            let sandbox = tokio::time::timeout(
                std::time::Duration::from_secs(45),
                PodmanSandbox::start_with_tools(config, self.tools.clone()),
            )
            .await
            .map_err(|_| SandboxError::Podman("创建沙箱容器超时".into()))??;
            *instance = Some(sandbox);
        }
        Ok(instance)
    }
}

#[async_trait::async_trait]
impl CodeExecutor for DesktopExecutor {
    async fn run_python(&self, code: &str) -> Result<ExecutionResult, SandboxError> {
        let mut instance = self.instance().await?;
        let result = instance
            .as_ref()
            .expect("sandbox initialized")
            .run_python(code)
            .await;
        if result.is_err() {
            instance.take();
        }
        result
    }

    async fn run_bash(&self, command: &str) -> Result<CommandResult, SandboxError> {
        let mut instance = self.instance().await?;
        let result = instance
            .as_ref()
            .expect("sandbox initialized")
            .run_bash(command)
            .await;
        if !result
            .as_ref()
            .is_ok_and(|output| !matches!(output.exit_code, -1 | 125))
        {
            instance.take();
        }
        result
    }

    async fn write_file(&self, path: &WorkspacePath, bytes: &[u8]) -> Result<(), SandboxError> {
        self.instance()
            .await?
            .as_ref()
            .expect("sandbox initialized")
            .write_file(path, bytes)
            .await
    }

    async fn read_artifact(
        &self,
        path: &WorkspacePath,
        limit: u64,
    ) -> Result<Vec<u8>, SandboxError> {
        let instance = self.instance.lock().await;
        let sandbox = instance.as_ref().ok_or_else(|| {
            SandboxError::Protocol("本会话还没有启动沙箱，请先执行生成步骤".into())
        })?;
        sandbox.read_artifact(path, limit).await
    }

    async fn shutdown(&self) -> Result<(), SandboxError> {
        if let Some(instance) = self.instance.lock().await.take() {
            instance.shutdown().await?;
        }
        Ok(())
    }
}
