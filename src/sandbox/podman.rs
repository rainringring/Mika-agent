//! 构造并管理 Podman 容器，转发 Python 与 Bash 执行请求，并按配置设置资源限制和目录挂载。

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
};

use crate::sandbox::{
    CodeExecutor, CommandResult, ExecutionResult, SandboxError, WorkspacePath,
    bridge::{SandboxTool, dispatch, python_stub},
    runner::RUNNER_PY,
};

#[derive(Debug, Clone, PartialEq)]
pub enum NetworkPolicy {
    Disabled,
    Enabled,
}

#[derive(Debug, Clone)]
pub struct PodmanConfig {
    pub binary: String,
    pub image: String,
    pub workspace: PathBuf,
    pub skills_dir: Option<PathBuf>,
    pub memory: String,
    pub cpus: f32,
    pub pids_limit: u32,
    pub network: NetworkPolicy,
    pub read_only_rootfs: bool,
    pub lifetime: Duration,
    pub exec_timeout: Duration,
    pub env: Vec<(String, String)>,
    pub(crate) temporary_workspace: Option<Arc<tempfile::TempDir>>,
}

impl PodmanConfig {
    pub fn new(workspace: impl Into<PathBuf>) -> Self {
        Self {
            binary: "podman".into(),
            image: "localhost/ai-agent-sandbox:latest".into(),
            workspace: workspace.into(),
            skills_dir: None,
            memory: "512m".into(),
            cpus: 1.0,
            pids_limit: 256,
            network: NetworkPolicy::Disabled,
            read_only_rootfs: true,
            lifetime: Duration::from_secs(300),
            exec_timeout: Duration::from_secs(30),
            env: vec![],
            temporary_workspace: None,
        }
    }

    pub(crate) fn use_temporary_workspace(&mut self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.workspace)?;
        let directory = Arc::new(tempfile::tempdir_in(&self.workspace)?);
        self.workspace = directory.path().to_owned();
        self.temporary_workspace = Some(directory);
        Ok(())
    }
}

// 镜像给出容器内的软件，运行参数另外施加资源、挂载、网络和权限边界。
pub fn build_run_args(cfg: &PodmanConfig, name: &str, runtime_dir: &Path) -> Vec<String> {
    let mut a: Vec<String> = vec![
        "run".into(),
        "-d".into(),
        "--rm".into(),
        "--pull=never".into(),
        format!("--name={name}"),
        format!("--memory={}", cfg.memory),
        format!("--cpus={}", cfg.cpus),
        format!("--pids-limit={}", cfg.pids_limit),
        "--cap-drop=ALL".into(),
        "--security-opt=no-new-privileges".into(),
        "-w".into(),
        "/workspace".into(),
        "-v".into(),
        format!("{}:/workspace", cfg.workspace.display()),
        "-v".into(),
        format!("{}:/opt/agent:ro", runtime_dir.display()),
    ];
    if cfg.network == NetworkPolicy::Disabled {
        a.push("--network=none".into());
    }
    if cfg.read_only_rootfs {
        a.push("--read-only".into());
        a.push("--tmpfs=/tmp:rw,size=64m".into());
    }
    if let Some(skills) = &cfg.skills_dir {
        a.push("-v".into());
        a.push(format!("{}:/skills:ro", skills.display()));
    }
    if cfg.binary.ends_with("podman") {
        a.push(format!("--timeout={}", cfg.lifetime.as_secs()));
    }
    for (k, v) in &cfg.env {
        a.push("-e".into());
        a.push(format!("{k}={v}"));
    }
    a.push(cfg.image.clone());
    a.push("sleep".into());
    a.push("infinity".into());
    a
}

fn reject_symlinks(base: &Path, rel: &Path) -> Result<(), SandboxError> {
    let mut cur = base.to_path_buf();
    for c in rel.components() {
        cur.push(c);
        if let Ok(meta) = std::fs::symlink_metadata(&cur)
            && is_link(&meta)
        {
            return Err(SandboxError::InvalidPath(format!(
                "symlink in path: {}",
                cur.display()
            )));
        }
    }
    Ok(())
}

fn is_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}

pub fn write_into_workspace(
    root: &Path,
    path: &WorkspacePath,
    bytes: &[u8],
) -> Result<(), SandboxError> {
    reject_symlinks(root, path.as_path())?;
    let dest = root.join(path.as_path());
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            std::io::Error::new(
                e.kind(),
                format!("create directory {}: {e}", parent.display()),
            )
        })?;
    }
    std::fs::write(&dest, bytes)
        .map_err(|e| std::io::Error::new(e.kind(), format!("write {}: {e}", dest.display())))?;
    Ok(())
}

struct Runner {
    #[allow(dead_code)]
    child: Child,
    stdin: ChildStdin,
    stdout: Lines<BufReader<ChildStdout>>,
    next_id: u64,
}

impl Runner {
    async fn send(&mut self, v: &Value) -> Result<(), SandboxError> {
        let mut line =
            serde_json::to_string(v).map_err(|e| SandboxError::Protocol(e.to_string()))?;
        line.push('\n');
        self.stdin.write_all(line.as_bytes()).await?;
        self.stdin.flush().await?;
        Ok(())
    }

    async fn recv(&mut self) -> Result<Value, SandboxError> {
        let line = self
            .stdout
            .next_line()
            .await?
            .ok_or_else(|| SandboxError::Protocol("runner closed its stdout".into()))?;
        serde_json::from_str(&line).map_err(|e| SandboxError::Protocol(e.to_string()))
    }
}

pub struct PodmanSandbox {
    cfg: PodmanConfig,
    name: String,
    _runtime_dir: tempfile::TempDir,
    tools: HashMap<String, Arc<dyn SandboxTool>>,
    runner: Mutex<Runner>,
}

fn podman_command(binary: &str) -> Command {
    let mut command = Command::new(binary);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    command.kill_on_drop(true);
    command
}

#[cfg(windows)]
pub(crate) async fn ensure_machine(binary: &str) -> Result<(), SandboxError> {
    static START: Mutex<()> = Mutex::const_new(());
    let _guard = START.lock().await;
    let connected = || async {
        tokio::time::timeout(
            Duration::from_secs(6),
            podman_command(binary)
                .args(["info", "--format", "{{.Host.OS}}"])
                .output(),
        )
        .await
        .is_ok_and(|result| result.is_ok_and(|output| output.status.success()))
    };
    if connected().await {
        return Ok(());
    }
    let start = tokio::time::timeout(
        Duration::from_secs(95),
        podman_command(binary)
            .args(["machine", "start", "--no-info"])
            .output(),
    )
    .await
    .map_err(|_| {
        SandboxError::Podman("启动 Podman 虚拟机超时，检查 Podman Desktop 或 WSL 后重试".into())
    })??;
    for _ in 0..8 {
        if connected().await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(750)).await;
    }
    Err(SandboxError::Podman(format!(
        "无法启动或连接已有的 Podman 虚拟机：{}",
        String::from_utf8_lossy(&start.stderr).trim()
    )))
}

async fn remove_container(binary: &str, name: &str) {
    let _ = podman_command(binary)
        .args(["rm", "-f", "-t", "0", name])
        .output()
        .await;
}

impl PodmanSandbox {
    pub async fn start(cfg: PodmanConfig) -> Result<Self, SandboxError> {
        Self::start_with_tools(cfg, Vec::new()).await
    }

    pub async fn start_with_tools(
        cfg: PodmanConfig,
        tools: Vec<Arc<dyn SandboxTool>>,
    ) -> Result<Self, SandboxError> {
        let name = format!("agent-sandbox-{}", uuid::Uuid::new_v4().simple());
        std::fs::create_dir_all(&cfg.workspace)?;
        let runtime_dir = match cfg.workspace.parent().filter(|parent| parent.is_dir()) {
            Some(parent) => tempfile::tempdir_in(parent)?,
            None => tempfile::tempdir()?,
        };
        // 启动前把内嵌运行器写到临时目录。容器启动参数会将该目录只读挂载到 /opt/agent。
        std::fs::write(runtime_dir.path().join("runner.py"), RUNNER_PY)?;

        let args = build_run_args(&cfg, &name, runtime_dir.path());
        let out = podman_command(&cfg.binary).args(&args).output().await?;
        if !out.status.success() {
            return Err(SandboxError::Podman(
                String::from_utf8_lossy(&out.stderr).into_owned(),
            ));
        }

        let spawned = podman_command(&cfg.binary)
            .args([
                "exec",
                "-i",
                name.as_str(),
                "python",
                "-u",
                "/opt/agent/runner.py",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                remove_container(&cfg.binary, &name).await;
                return Err(e.into());
            }
        };
        let (stdin, stdout) = match (child.stdin.take(), child.stdout.take()) {
            (Some(i), Some(o)) => (i, o),
            _ => {
                remove_container(&cfg.binary, &name).await;
                return Err(SandboxError::Protocol("runner pipes unavailable".into()));
            }
        };

        let sandbox = Self {
            cfg,
            name,
            _runtime_dir: runtime_dir,
            tools: tools
                .iter()
                .map(|t| (t.name().to_string(), t.clone()))
                .collect(),
            runner: Mutex::new(Runner {
                child,
                stdin,
                stdout: BufReader::new(stdout).lines(),
                next_id: 0,
            }),
        };

        for t in &tools {
            let r = sandbox.run_python(&python_stub(t.as_ref())).await?;
            if let Some(e) = r.error {
                return Err(SandboxError::Protocol(format!(
                    "failed to register sandbox tool {}: {}",
                    t.name(),
                    e.value
                )));
            }
        }
        Ok(sandbox)
    }

    async fn exchange(&self, r: &mut Runner, id: u64) -> Result<ExecutionResult, SandboxError> {
        loop {
            let msg = r.recv().await?;
            match msg["type"].as_str() {
                Some("tool_call") => {
                    let reply = dispatch(&self.tools, &msg).await;
                    r.send(&reply).await?;
                }
                Some("result") if msg["id"].as_u64() == Some(id) => {
                    return serde_json::from_value(msg)
                        .map_err(|e| SandboxError::Protocol(e.to_string()));
                }
                _ => {}
            }
        }
    }
}

#[async_trait]
impl CodeExecutor for PodmanSandbox {
    async fn run_python(&self, code: &str) -> Result<ExecutionResult, SandboxError> {
        let mut r = self.runner.lock().await;
        r.next_id += 1;
        let id = r.next_id;
        r.send(&json!({
            "type": "exec",
            "id": id,
            "code": code,
            "timeout": self.cfg.exec_timeout.as_secs(),
        }))
        .await?;

        let hard = self.cfg.exec_timeout + Duration::from_secs(5);
        match tokio::time::timeout(hard, self.exchange(&mut r, id)).await {
            Ok(res) => res,
            Err(_) => Err(SandboxError::HardTimeout),
        }
    }

    async fn run_bash(&self, command: &str) -> Result<CommandResult, SandboxError> {
        let secs = self.cfg.exec_timeout.as_secs().to_string();
        let out = podman_command(&self.cfg.binary)
            .args([
                "exec",
                self.name.as_str(),
                "timeout",
                "-s",
                "KILL",
                secs.as_str(),
                "bash",
                "-lc",
                command,
            ])
            .output()
            .await?;
        Ok(CommandResult {
            stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            exit_code: out.status.code().unwrap_or(-1),
        })
    }

    async fn write_file(&self, path: &WorkspacePath, bytes: &[u8]) -> Result<(), SandboxError> {
        write_into_workspace(&self.cfg.workspace, path, bytes)
    }

    async fn read_artifact(
        &self,
        path: &WorkspacePath,
        limit: u64,
    ) -> Result<Vec<u8>, SandboxError> {
        use std::io::Read;
        let _runner = self.runner.lock().await;
        let root = self.cfg.workspace.canonicalize()?;
        reject_symlinks(&root, path.as_path())?;
        let path = root.join(path.as_path()).canonicalize()?;
        if !path.starts_with(&root) || !path.is_file() {
            return Err(SandboxError::InvalidPath("只能导出沙箱中的普通文件".into()));
        }
        let mut output = Vec::new();
        std::fs::File::open(path)?
            .take(limit + 1)
            .read_to_end(&mut output)?;
        if output.len() as u64 > limit {
            return Err(SandboxError::Protocol(format!(
                "沙箱产物超过 {} MiB 上限",
                limit / (1024 * 1024)
            )));
        }
        Ok(output)
    }
    async fn shutdown(&self) -> Result<(), SandboxError> {
        remove_container(&self.cfg.binary, &self.name).await;
        Ok(())
    }
}

impl Drop for PodmanSandbox {
    fn drop(&mut self) {
        let mut command = std::process::Command::new(&self.cfg.binary);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000);
        }
        let _ = command
            .args(["rm", "-f", "-t", "0", self.name.as_str()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;

    // Requires a running Podman service and the image documented in README.md.
    #[tokio::test]
    #[ignore = "requires Podman and the sandbox image"]
    async fn python_executes_statements_and_preserves_session_state() {
        let workspace = tempfile::tempdir().unwrap();
        let sandbox = PodmanSandbox::start(PodmanConfig::new(workspace.path()))
            .await
            .unwrap();
        let first = sandbox
            .run_python("x = 41\nprint('ready')\nx + 1")
            .await
            .unwrap();
        assert_eq!(first.stdout, "ready\n");
        assert_eq!(first.value.as_deref(), Some("42"));
        assert!(first.error.is_none());
        let second = sandbox.run_python("x += 1\nx").await.unwrap();
        assert_eq!(second.value.as_deref(), Some("42"));
        sandbox
            .write_file(&WorkspacePath::parse("input.txt").unwrap(), b"root")
            .await
            .unwrap();
        sandbox
            .write_file(
                &WorkspacePath::parse("nested/input.txt").unwrap(),
                b"uploaded",
            )
            .await
            .unwrap();
        let uploaded = sandbox
            .run_python("open('/workspace/nested/input.txt').read()")
            .await
            .unwrap();
        assert_eq!(uploaded.value.as_deref(), Some("'uploaded'"));
        let failure = sandbox.run_python("raise ValueError('bad')").await.unwrap();
        assert_eq!(failure.error.unwrap().name, "ValueError");
        sandbox.shutdown().await.unwrap();
    }
}
