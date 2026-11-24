//! 汇总会话数据模型和管理接口，供 Agent 与多 Agent 运行器共用。

pub mod model;
pub mod session_manager;
pub use session_manager as manager;
