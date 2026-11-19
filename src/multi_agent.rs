//! Composable Agent nodes, workflows, and session-aware execution.

pub mod node;
pub mod runner;
pub mod tree;
pub mod workflow;

pub use node::{AgentNode, NamedAgent};
pub use workflow::{LoopWorkflow, ParallelWorkflow, SequentialWorkflow, TransferWorkflow};

#[cfg(test)]
mod tests;
