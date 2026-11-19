# Rust AI Agent

Agent 使用 `OPENAI_BASE_URL` 和 `OPENAI_API_KEY` 连接兼容 Chat Completions 的服务，默认模型为 `deepseek-flash`。密钥应保存在本机配置中。

## Windows 桌面版

桌面版使用 Tauri 和 WebView2 显示本地界面，Rust 负责模型请求、工具、会话与审批。安装 Rust、Windows C++ Build Tools 和 Microsoft Edge WebView2 Runtime 后，在项目根目录运行。

```powershell
cargo run --locked --manifest-path desktop/Cargo.toml --target-dir target
```

桌面版从 `%APPDATA%\local.rustagent.desktop\.env` 读取配置，修改后重启应用。首次可手动创建此目录和文件。开发构建在该文件缺失时会读取项目根目录的 `.env`。配置示例中的地址和密钥请替换为实际值。

```dotenv
OPENAI_BASE_URL=https://api.deepseek.com/v1
OPENAI_API_KEY=your-key
AGENT_MODEL=deepseek-flash
```

打开界面后选择工作区文件夹，再输入任务。发送后，界面会显示正在工作的 Agent，并逐步显示转交、工具结果和回复。结束时会显示结果提示，失焦时任务栏也会提醒。拖动输入框上方的横条可以调节高度，也可以聚焦横条后按上下方向键。会话与设置保存在本机的 `desktop.sqlite` 中，左侧列表可以打开或删除会话记录。

桌面版默认启用代码沙箱、技能和长期记忆，可从右上角的设置调整。沙箱需要已运行的 Podman 与下文的沙箱镜像，文件按会话隔离。技能目录可在设置里选择，也可以用 `SKILLS_DIR` 指定初始目录，默认使用应用数据目录下的 `skills`。每项技能放在独立子目录中的 `SKILL.md`，Agent 根据名称和描述选择是否加载。长期记忆按工作区保存，提炼记忆时会使用配置的模型。音频分析需要配置 `AUDIO_MODEL` 并在设置中启用。

文件工具只能操作选定工作区。要求制作网页或文件时，代码 Agent 可以通过 `write_file` 交付实际产物。创建和覆盖都要先审批，覆盖还须显式指定。可以先试「做一个能打开的 Todo List 网页，写到 `todo-list/index.html`」，批准后到工作区打开该文件。

删除文件、解压、沙箱执行、发送音频和变更费用记录也需要审批。解压使用工作区内的新目录，上传到沙箱的目录可通过 `UPLOAD_ROOT` 配置。Agent 可将你输入的内容和读取的工具结果发送给配置的模型服务。桌面程序内置费用与维基百科 MCP 服务，费用查询和变更仍需运行下文的费用 API。

桌面的网页检索依赖 `TAVILY_API_KEY`。较长的检索结果会按查询重排，优先保留每个来源的相关片段。重排默认使用本地字符双字特征，配置 `EMBEDDING_MODEL` 后可用服务端向量，调用失败时回退到本地。长期记忆开启时，相关历史任务记录会进入模型上下文。本地记忆索引保留原始提问的片段，方便使用原语言查找。上下文优化在约 20,000 token 时触发，依次尝试工具内容压缩和摘要，必要时裁剪旧历史，保留最新用户请求及工具调用配对。

生成 Windows NSIS 安装包时，在项目根目录运行下列命令。默认输出在 `desktop/target/release/bundle/nsis`，具体位置随 Cargo 目标目录配置变化。

```powershell
Push-Location desktop
npx --yes @tauri-apps/cli@2 build --bundles nsis
Pop-Location
```

发布版启动需要对 WebView2 用户数据目录的写入权限。如果从受限进程启动且默认目录不可写，可在同一个 PowerShell 中将 `WEBVIEW2_USER_DATA_FOLDER` 设置为当前用户可写的专用目录，再启动桌面程序。

如果安装包生成在带低完整性标签的构建目录中，请将安装包复制到普通的用户可写目录后再验收。在 Windows 上检查程序是否实际安装、能否启动，以及「已安装的应用」和开始菜单中是否出现入口；静默安装的退出码不能代替这些检查。

桌面版设置页现在显示当前团队实际注册的工具与沙箱状态。开启沙箱后可以经审批导入所选工作区的文件，无须额外配置 UPLOAD_ROOT；工作区外文件和受保护配置仍然禁止导入。CLI 的上传范围仍由 UPLOAD_ROOT 控制。权限目前为逐次工具审批，尚无可切换的权限模式；Podman 停止时需要手动启动，随后保存设置重新连接。

## 终端版

安装 Rust 和 Windows C++ Build Tools，然后在项目目录运行：

```powershell
cargo build --bins
cargo run --bin ai-agent
cargo run --bin ai-agent -- "请计算 12345 × 6789"
```

默认终端会按任务转交检索、数学、代码或写作专家。输入 `/help` 查看命令。`/agents` 和 `/tools` 显示实际分工，`/status` 和 `/history [n]` 显示会话状态，`/remember` 可在启用长期记忆后保存当前会话。输入行末加反斜杠可以继续下一行。

记账功能还需另行运行 [expense-tracker-api](https://github.com/solenovex/expense-tracker-api)：在相邻的 `E:\rust-agent\expense-tracker-api` 目录运行 `cargo run`。Agent 默认通过 `http://127.0.0.1:3000` 连接，数据仅保存在其进程内，重启会重置。Agent 自动启动同目录的 `expense_mcp_server` 和 `wikipedia_mcp_server`；可通过 `EXPENSE_API_URL` 和 `EXPENSE_API_KEY` 覆盖默认地址和开发密钥。费用金额以货币单位输入，日期使用 `YYYY-MM-DD`。

代码执行默认关闭。要启用，先启动 Podman machine 并构建镜像：

```powershell
podman machine start
podman build -t localhost/ai-agent-sandbox:latest -f sandbox/Containerfile sandbox/
$env:CODE_EXECUTION = 'podman'
cargo run --bin ai-agent
```

可使用 `SANDBOX_WORKSPACE`、`UPLOAD_ROOT` 和 `SKILLS_DIR` 配置沙箱工作目录、允许上传的目录和技能目录。工作目录须对 Agent 进程可写；例如可使用项目内的 `target\agent-workspace`。代码执行与上传需要交互确认。

任务记忆默认关闭。设置 `AGENT_MEMORY=1` 可启用：默认使用 DeepSeek 的 JSON 输出和本地字符双字词面检索，不需要 embeddings 接口。词面检索不是语义向量检索；如服务提供 embeddings，可设置 `EMBEDDING_MODEL`。本地索引默认写入 `agent-memory-local.sqlite`，外部 embeddings 默认使用 `agent-memory.sqlite`；可用 `AGENT_MEMORY_DB` 覆盖路径。

如 Windows 上构建时 MSVC 无法创建临时文件，可在 Developer Command Prompt 中将 `TEMP` 和 `TMP` 指向可写的项目 `target` 目录，并设置 `CARGO_PROFILE_DEV_DEBUG=0` 与 `CARGO_PROFILE_TEST_DEBUG=0` 后重试。测试命令为 `cargo test --all-targets`。

沙箱集成测试需要已运行的 Podman 和上述镜像，单独运行：`cargo test --lib python_executes_statements_and_preserves_session_state -- --ignored`。

## 多 Agent

`cargo run --bin multi_agent -- "你的问题"` 运行分析和审查两个顺序 Agent；模型默认使用项目的 `deepseek-flash`，可通过 `AGENT_MODEL` 覆盖。`multi_agent` 模块还提供可组合的顺序、并行和有界循环工作流。顺序工作流将上一节点的结果作为下一节点输入；并行工作流隔离分支上下文并汇总结果。顺序、循环和转交流程支持在等待确认后从原节点恢复；并行分支内的工具确认暂不支持。使用 `cargo run --bin multi_agent -- --transfer "你的问题"` 体验按专长转交；该示例使用 `AgentTreeNode` 建树，并自动生成父、子和同级转交目标，可用 `with_peer_transfer(false)` 禁用同级转交。使用 `cargo run --bin multi_agent -- --delegate "你的问题"` 体验子 Agent 作为工具。`--delegate-workflow` 则将整个写作与审查工作流作为工具委派。`cargo run --bin multi_agent -- --chat` 启动有会话记忆的多轮对话，支持 `/new` 和 `/quit`，并接入计算、搜索、费用 MCP 和文件工具；`--parallel` 演示并行分析，`--synthesize` 将并行分析结果交给汇总 Agent，`--loop` 演示有界的分析与审查循环。

如需让工作流节点输出固定 JSON 结构，可将 `FinalAnswerTool<T>` 按工具名 `final_answer` 注册到该节点的工具箱。运行时会验证输出并结束当前节点。

源码按职责划分。`application` 组装桌面端和终端共用的团队，`terminal` 处理终端交互，`desktop` 提供 Windows 界面，`agent` 管理执行，`multi_agent/workflow` 提供编排，`tool/file` 存放文件与媒体工具。

文件工具 `read_file` 和 `read_media` 可直接提取 PDF 文本层。配置支持音频输入的 `AUDIO_MODEL` 后，`read_media` 也可分析 WAV 和 MP3。
