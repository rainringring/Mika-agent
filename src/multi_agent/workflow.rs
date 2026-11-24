//! 导出串行、并行、循环与按名称转交四种工作流策略。

mod cycle;
mod parallel;
mod sequential;
mod transfer;

pub use cycle::{LoopWorkflow, StopCondition};
pub use parallel::ParallelWorkflow;
pub use sequential::SequentialWorkflow;
pub use transfer::TransferWorkflow;
