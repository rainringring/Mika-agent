# Callback 与任务记忆

参考上游 `solenovex/rust-ai-agent` 的提交 `5a2e97d3318ae61828a1b612f0f12b79594a0cdc`。原始项目及重构前本地文件位于 `E:\rust-agent\archives\baseline-20261115`。

启动终端程序前配置 async-openai 使用的 `OPENAI_API_KEY` 和兼容服务地址 `OPENAI_BASE_URL`。服务需支持 chat completion 的 JSON schema 响应及 embedding；当前模型名分别在 `src/constant.rs` 配置。运行 `cargo run --bin ai-agent`。任务结束时 callback 提取任务摘要并查重，记录保存在启动目录的 `agent-memory.sqlite`；每次请求前按用户消息检索并注入相关记录，也可由模型调用 `recall_memory`。`/new` 不会清除长期记忆。

这是上游的任务经验记忆：只有执行历史中读取过的信息可能进入摘要，工具结果提取时最多保留前 500 个字符，并非完整项目文件索引或按项目隔离的数据库。提取、embedding 失败会输出警告并跳过保存；检索失败不会中断对话。数据库包含对话摘要，应自行妥善保管。

## 目录组织

- `src/agent/`：执行流程、事件、上下文和 callback 接口。
- `src/agent/callback/`：按 `before_llm_callback`、`before_tool_callback`、`after_tool_callback` 分组；保留原有平铺导入路径。
- `src/memory/`：任务记忆模型、提示词、管理、存储与保存回调。
- `src/tool/`：工具实现；原 `tools` 模块路径作为兼容别名保留。
- `src/search/`：分块、嵌入和向量检索；原 `knowledge_base` 路径作为兼容别名保留。
- `src/llm/`、`src/session/`、`src/gaia/`：模型请求、会话及评测。

本地原有费用、文件等功能继续保留；上游独有模块尚未引入。结构调整前的完整代码留档在 `E:\rust-agent\archives\pre-structure-20261115`。
