# Rust AI Agent

终端助手使用 `.env` 中的 `OPENAI_BASE_URL` 和 `OPENAI_API_KEY` 连接兼容 Chat Completions 的服务；当前模型仍为 `deepseek-flash`。不要提交密钥。

## 运行

安装 Rust 和 Windows C++ Build Tools，然后在项目目录运行：

```powershell
cargo build --bins
cargo run --bin ai-agent
```

记账功能还需另行运行 [expense-tracker-api](https://github.com/solenovex/expense-tracker-api)：在相邻的 `E:\rust-agent\expense-tracker-api` 目录运行 `cargo run`。它默认监听 `127.0.0.1:3000`，数据仅保存在其进程内，重启会重置。Agent 自动启动同目录的 `expense_mcp_server`；可通过 `EXPENSE_API_URL` 和 `EXPENSE_API_KEY` 覆盖默认地址和开发密钥。费用金额以货币单位输入，日期使用 `YYYY-MM-DD`。

代码执行默认关闭。要启用，先启动 Podman machine 并构建镜像：

```powershell
podman machine start
podman build -t localhost/ai-agent-sandbox:latest -f sandbox/Containerfile sandbox/
$env:CODE_EXECUTION = 'podman'
cargo run --bin ai-agent
```

可使用 `SANDBOX_WORKSPACE`、`UPLOAD_ROOT` 和 `SKILLS_DIR` 配置沙箱工作目录、允许上传的目录和技能目录。工作目录须对 Agent 进程可写；例如可使用项目内的 `target\agent-workspace`。代码执行与上传需要交互确认。

任务记忆默认关闭：它需要同一个模型服务同时支持 embeddings 和 JSON Schema 格式的聊天响应。当前配置的 DeepSeek 兼容服务在本机测试时不支持这些接口。若服务支持，可设置 `AGENT_MEMORY=1`，并按需设置 `EMBEDDING_MODEL`；已有记忆数据库不会被删除。

如 Windows 上构建时 MSVC 无法创建临时文件，可在 Developer Command Prompt 中将 `TEMP` 和 `TMP` 指向可写的项目 `target` 目录，并设置 `CARGO_PROFILE_DEV_DEBUG=0` 与 `CARGO_PROFILE_TEST_DEBUG=0` 后重试。测试命令为 `cargo test --all-targets`。

沙箱集成测试需要已运行的 Podman 和上述镜像，单独运行：`cargo test --lib python_executes_statements_and_preserves_session_state -- --ignored`。
