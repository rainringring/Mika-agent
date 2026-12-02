# Mika

Mika 是一个用 Rust 和 Tauri 开发的 Windows 桌面 AI Agent。选择本地工作区后，你可以通过对话让 Mika 读取文档、生成或修改文件，也可以把代码任务交给隔离沙箱。Mika 接入 DeepSeek 及兼容 Chat Completions 的模型服务，并在界面中实时显示回复、工具调用和执行进度。

## 核心功能

- **执行中补充要求**。可以在同一会话里补充任务或停止生成。等待工具审批时，也可以补充要求，让 Mika 重新规划。
- **文件审批与撤回**。Mika 默认在修改工作区文件前请求审批，写入后核对文件是否落盘。你可以直接打开产物所在目录，或撤回受支持的文件操作。
- **多 Agent 协作与隔离执行**。按任务将检索、计算、代码和写作交给相应的 Agent，通过 MCP 接入工具，并使用 Podman 沙箱运行 Python 和 Bash。

## 下载与快速开始

1. 从 [最新发布页](https://github.com/rainringring/Mika-agent/releases/latest) 的 Assets 下载并运行 Windows x64 安装程序。
2. 打开 Mika，在「设置 → 模型连接」填写 API 基础地址、模型名称和自己的 API 密钥，然后点击「保存模型配置」。默认模型为 `deepseek-flash`，也可以使用兼容 Chat Completions 的 API。
3. 在左侧选择工作区，例如新建一个空文件夹。发送「创建 hello.txt，写入你好」，核对路径后批准写入。完成后可以打开产物所在目录或撤回文件操作。

## Windows 桌面版

### 从源码运行

桌面版使用 Tauri 和 WebView2 显示本地界面，Rust 负责模型请求、工具、会话与审批。安装 Rust、Windows C++ Build Tools 和 Microsoft Edge WebView2 Runtime 后，在项目根目录运行。

```powershell
cargo run --locked --manifest-path desktop/Cargo.toml --target-dir target
```

打开「设置 → 模型连接」，填入 API 基础地址、模型名称和 API 密钥，再点击「保存模型配置」。Mika 先校验格式，再向配置的服务发送一条固定的简短请求，确认密钥和模型可用后保存。校验失败时，原因显示在保存按钮下方。Windows 会用当前用户的 DPAPI 加密保存密钥。功能开关使用「保存功能设置」，设置页底部显示 Mika 版本号。

桌面版也支持从 `%APPDATA%\local.rustagent.desktop\.env` 读取环境配置，修改文件后需重启应用。开发构建在该文件缺失时会读取项目根目录的 `.env`。「移除已保存密钥，改用环境配置」可切回这套来源。

```dotenv
OPENAI_BASE_URL=https://api.deepseek.com/v1
OPENAI_API_KEY=your-key
AGENT_MODEL=deepseek-flash
```

打开界面后选择工作区文件夹，再输入任务。每轮「执行过程」实时显示推理状态、转交和工具结果，展开可查看已生成的任务计划及工具详情。回复仍逐字显示。结束时会显示结果提示，失焦时任务栏也会提醒。拖动输入框上方的横条可以调节高度，也可以聚焦横条后按上下方向键。会话与设置保存在本机的 `desktop.sqlite` 中，左侧列表可以打开或删除会话记录。

选择工作区后，可使用输入框旁的「附件」添加文档或数据文件，每轮最多 8 个、每个最多 32 MiB，总计最多 96 MiB。文件副本保存在工作区，发送后 Agent 可按路径读取。文本和表格每次读取返回约 32 KiB，可按行继续读取。只读模式暂停附件导入。移除待发送附件会将其从本轮消息中取消，已经导入的工作区副本仍可在文件资源管理器中管理。任务失败后可以在同一会话发消息继续。

用户消息发送后在对话中渲染 Markdown 和 LaTeX，Agent 回复会随流式输出更新。可用 `$...$` 或 `\(...\)` 写行内公式，用 `$$...$$` 或 `\[...\]` 写独立公式。成品写入工作区后，回执中的「打开所在目录」会在 Windows 文件资源管理器定位该文件夹。

桌面版默认启用代码沙箱、技能和长期记忆，可从右上角的设置调整。沙箱需要已运行的 Podman 与下文的沙箱镜像，文件按会话隔离。技能目录可在设置里选择，也可以用 `SKILLS_DIR` 指定初始目录，默认使用应用数据目录下的 `skills`。每项技能放在独立子目录中的 `SKILL.md`，Agent 根据名称和描述选择是否加载。长期记忆按工作区保存，提炼记忆时会使用配置的模型。音频分析需要配置 `AUDIO_MODEL` 并在设置中启用。

文件工具以选定工作区为根目录。权限和推理强度按会话设置，新会话使用「工作区审批」和「模型默认」。已有的逐次审批、工作区写入和扩展工作区设置会归并为「工作区审批」。应用保留原来的数据标识，旧版会话和本机配置可继续读取。

| 模式 | 查询和读取 | 沙箱执行与导入 | 可撤回的工作区写入、删除和导出 |
| --- | --- | --- | --- |
| 只读 | 直接 | 审批后执行 | 禁止 |
| 工作区审批 | 直接 | 审批后执行 | 审批后执行 |
| 完全访问 | 直接 | 直接 | 直接 |

会话默认勾选「仅可撤回」。沙箱使用应用私有的临时目录，该目录会在当前沙箱实例释放时清理。切换会话或重建工具时，先把需要保留的结果导出到工作区。取消勾选后，沙箱产物可保留在应用私有会话目录中。此时，非只读模式还可审批解压、外部写入和打开网页，完全访问可审批运行本机 PowerShell。

发送「打开桌面上的夸克」等明确的应用启动请求时，Mika 会从桌面和开始菜单查找，展示实际应用名、来源、目标和快捷方式自带参数，再请求一次审批。支持指向本机应用的 `.lnk`、已注册的开始菜单应用，以及 HTTP、HTTPS、Steam 游戏 `.url`。匹配优先使用完整名称，也支持唯一的简称和近似名称。批准后会再次核对目标，快捷方式改动时需要重新审批。所有会话权限模式都能使用，包括勾选「仅可撤回」时。

聊天标题栏的「撤回文件操作」可在当前工作区从新到旧多次撤回。只读、等待审批和生成中都可以使用。在生成中确认撤回时，Mika 先停止该工作区的生成，再核对文件记录。应用先提交备份，再新建、覆盖、删除或导出文件。每次撤回会核对文件的当前内容，并保留后来添加的文件。已有文件的内容备份上限为 32 MiB。启动应用、任意系统命令和第三方服务的副作用不进入文件撤回日志。

解压使用工作区内的新目录。沙箱只能收到主动导入的工作区文件。Agent 可将你输入的内容和读取的工具结果发送给配置的模型服务。桌面程序内置费用与维基百科 MCP 服务，费用查询和变更仍需运行下文的费用 API。

桌面的网页检索依赖 `TAVILY_API_KEY`。较长的检索结果会按查询重排，优先保留每个来源的相关片段。重排默认使用本地字符双字特征，配置 `EMBEDDING_MODEL` 后可用服务端向量，调用失败时回退到本地。长期记忆开启时，相关历史任务记录会进入模型上下文。本地记忆索引保留原始提问的片段，方便使用原语言查找。上下文优化依次尝试工具内容压缩和摘要，必要时裁剪旧历史，保留最新用户请求及工具调用配对。估算阈值默认为 20,000 token，桌面端对支持推理档位的模型使用 64,000 token。

生成 Windows NSIS 安装包时，在项目根目录运行下列命令。默认输出在 `desktop/target/release/bundle/nsis`，具体位置随 Cargo 目标目录配置变化。

```powershell
Push-Location desktop
npx --yes @tauri-apps/cli@2 build --bundles nsis
Pop-Location
```

发布版启动需要对 WebView2 用户数据目录的写入权限。如果从受限进程启动且默认目录不可写，可在同一个 PowerShell 中将 `WEBVIEW2_USER_DATA_FOLDER` 设置为当前用户可写的专用目录，再启动桌面程序。

如果安装包生成在带低完整性标签的构建目录中，请将安装包复制到普通的用户可写目录后再验收。在 Windows 上检查程序是否实际安装、能否启动，以及「已安装的应用」和开始菜单中是否出现入口；静默安装的退出码不能代替这些检查。

设置页显示当前工具和沙箱状态。首次批准文件导入或执行时，桌面版会启动已有的 Podman 虚拟机并创建会话容器。首次部署需要安装 Podman、初始化虚拟机和构建镜像。沙箱内的 Python 和 Bash 可复用同一目录中的脚本与中间文件。Pillow 和 Matplotlib 可用于程序绘图，镜像中的 FFmpeg 可用于编码程序动画。导出支持 UTF-8 文本（1 MiB）以及 PNG、JPEG、GIF、WebP、MP4 和 WebM（每个 32 MiB）。本地程序绘图与视频编码由脚本和镜像提供。创意文生图或文生视频需要另外配置生成服务。CLI 的上传范围仍由 UPLOAD_ROOT 控制。DeepSeek 支持模型默认、关闭、低、高、最高推理档位。桌面代码任务的单次模型响应预算为 24,576 token，最高推理档为 49,152，截断时扩大至 65,536 后重试一次。桌面 DeepSeek 会话在估算达到 64,000 token 时启动上下文压缩。输入框按 Enter 发送，Shift + Enter 换行。

模型仍在发送 `write_file` 参数时，桌面可在常规时限后继续等待。到达常规时限时，最近 30 秒仍需有写入参数分片，最多额外等待 5 分钟，延长量也受当前推理档的常规时限限制。可以随时按「停止」。

桌面流式回复提前中断时，Mika 会在当前执行步骤自动重试一次。初次收到的半截文本和未完成的工具参数在重试时清除，先前已经完成的工具结果继续用于本轮。若只交付了部分文件，界面保留已核验成品和回复中可用的草稿，并指出缺少落盘的文件。

任务运行中可以点击「停止」，也可以直接在输入框补充要求并按 Enter。补充会加入当前任务，正在生成的旧回复会中止，已开始的工具批次执行后再处理新要求。等待审批时可选择「补充并重新规划」，旧审批随即失效，新的待审批操作仍须确认。任务结束时尚未处理的补充会保留在输入框。

顶部显示当前请求使用的 API 模型 ID。在会话中问「你是什么模型？」也可以查看。这个 ID 来自运行配置，兼容服务可以用别名映射到后端模型。

当前请求明确禁止 2D Canvas 时，HTML 写入与沙箱导出会检查内联脚本中的字面量 `getContext('2d')` 调用。检查失败会返回具体原因，此次操作不会改动工作区文件。网页运行及交互效果仍需在浏览器验收。

明确要求直接交付单文件 HTML 时，桌面会优先提供文件工具。要求执行、测试或使用附件时仍可按权限使用沙箱。至少 2 KiB 的文件写入成功后，后续模型请求用成功回执和路径代替重复的文件正文。本地工具记录和待审批内容保留原文。

对指明一个保存路径的单文件 HTML 交付，成功写入且路径和基本 HTML 结构吻合时，Mika 可直接生成落盘回执。附带检查、说明、多文件要求的任务继续执行常规流程。

## 终端版

安装 Rust 和 Windows C++ Build Tools，然后在项目目录运行：

```powershell
cargo build --bins
cargo run --bin mika
cargo run --bin mika -- "请计算 12345 × 6789"
```

默认终端会按任务转交检索、数学、代码或写作专家。输入 `/help` 查看命令。`/agents` 和 `/tools` 显示实际分工，`/status` 和 `/history [n]` 显示会话状态，`/remember` 可在启用长期记忆后保存当前会话。输入行末加反斜杠可以继续下一行。

记账功能还需另行运行 [expense-tracker-api](https://github.com/solenovex/expense-tracker-api)：在相邻的 `E:\rust-agent\expense-tracker-api` 目录运行 `cargo run`。Agent 默认通过 `http://127.0.0.1:3000` 连接，数据仅保存在其进程内，重启会重置。Agent 自动启动同目录的 `expense_mcp_server` 和 `wikipedia_mcp_server`；可通过 `EXPENSE_API_URL` 和 `EXPENSE_API_KEY` 覆盖默认地址和开发密钥。费用金额以货币单位输入，日期使用 `YYYY-MM-DD`。

代码执行默认关闭。要启用，先启动 Podman machine 并构建镜像：

```powershell
podman machine start
podman build -t localhost/ai-agent-sandbox:latest -f sandbox/Containerfile sandbox/
$env:CODE_EXECUTION = 'podman'
cargo run --bin mika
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
