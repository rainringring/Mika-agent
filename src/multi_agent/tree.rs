//! 将树形 Agent 配置转换为有名称的路由节点，根据父子关系配置允许的转交目标。
//! Build a transfer workflow from an owned tree of agents.
//! An owned tree makes multiple parents and reference cycles impossible.
use super::{AgentNode, NamedAgent, TransferWorkflow};
use crate::agent::{
    context::ExecutionContext,
    runtime::{Agent, AgentResult},
};
use async_trait::async_trait;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

pub struct AgentTreeNode {
    name: String,
    description: String,
    agent: Agent,
    children: Vec<AgentTreeNode>,
    allow_peer_transfer: bool,
}
impl AgentTreeNode {
    pub fn new(name: impl Into<String>, description: impl Into<String>, agent: Agent) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            agent,
            children: Vec::new(),
            allow_peer_transfer: true,
        }
    }
    pub fn with_children(mut self, children: Vec<Self>) -> Self {
        self.children = children;
        self
    }
    pub fn with_peer_transfer(mut self, enabled: bool) -> Self {
        self.allow_peer_transfer = enabled;
        self
    }
    pub fn build(self, max_transfers: usize) -> anyhow::Result<AgentTree> {
        let root = self.name.clone();
        let mut flat = Vec::new();
        flatten(self, None, &mut flat);
        let mut index = HashMap::new();
        for (i, entry) in flat.iter().enumerate() {
            if entry.name.trim().is_empty() || index.insert(entry.name.clone(), i).is_some() {
                anyhow::bail!("agent tree requires unique, non-empty names");
            }
        }
        let mut allowed = HashMap::new();
        for node in &flat {
            let mut names: Vec<String> = flat
                .iter()
                .filter(|n| n.parent.as_deref() == Some(node.name.as_str()))
                .map(|n| n.name.clone())
                .collect();
            if let Some(parent) = &node.parent {
                names.push(parent.clone());
                if node.allow_peer_transfer {
                    names.extend(
                        flat.iter()
                            .filter(|n| {
                                n.parent.as_deref() == Some(parent.as_str()) && n.name != node.name
                            })
                            .map(|n| n.name.clone()),
                    );
                }
            }
            let mut seen = HashSet::new();
            names.retain(|n| seen.insert(n.clone()));
            allowed.insert(node.name.clone(), names);
        }
        let descriptions: HashMap<_, _> = flat
            .iter()
            .map(|n| (n.name.clone(), n.description.clone()))
            .collect();
        let mut nodes: Vec<Arc<dyn AgentNode>> = Vec::new();
        for node in flat {
            let targets = allowed[&node.name]
                .iter()
                .map(|name| (name.clone(), descriptions[name].clone()))
                .collect();
            let agent = node.agent.with_transfer_targets(targets);
            nodes.push(Arc::new(NamedAgent::new(node.name, agent)));
        }
        Ok(AgentTree {
            allowed,
            workflow: TransferWorkflow {
                name: format!("tree:{root}"),
                entry: root,
                nodes,
                max_transfers,
            },
        })
    }
}
struct FlatNode {
    name: String,
    description: String,
    agent: Agent,
    parent: Option<String>,
    allow_peer_transfer: bool,
}
fn flatten(node: AgentTreeNode, parent: Option<String>, output: &mut Vec<FlatNode>) {
    let AgentTreeNode {
        name,
        description,
        agent,
        children,
        allow_peer_transfer,
    } = node;
    for child in children {
        flatten(child, Some(name.clone()), output);
    }
    output.push(FlatNode {
        name,
        description,
        agent,
        parent,
        allow_peer_transfer,
    });
}
pub struct AgentTree {
    allowed: HashMap<String, Vec<String>>,
    workflow: TransferWorkflow,
}
impl AgentTree {
    pub fn transfer_targets(&self, name: &str) -> Option<&[String]> {
        self.allowed.get(name).map(Vec::as_slice)
    }
}
#[async_trait]
impl AgentNode for AgentTree {
    fn name(&self) -> &str {
        &self.workflow.name
    }
    async fn execute(
        &self,
        input: Option<String>,
        context: ExecutionContext,
    ) -> anyhow::Result<AgentResult> {
        self.workflow.execute(input, context).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::ToolBox;
    fn node(name: &str) -> AgentTreeNode {
        AgentTreeNode::new(
            name,
            name,
            Agent::new("test", Some("test"), Arc::new(ToolBox::new())),
        )
    }
    #[test]
    fn allows_children_parent_and_peers() {
        let tree = node("root")
            .with_children(vec![
                node("math").with_children(vec![node("algebra")]),
                node("writing").with_peer_transfer(false),
            ])
            .build(5)
            .unwrap();
        assert_eq!(tree.transfer_targets("root").unwrap(), ["math", "writing"]);
        assert_eq!(
            tree.transfer_targets("math").unwrap(),
            ["algebra", "root", "writing"]
        );
        assert_eq!(tree.transfer_targets("writing").unwrap(), ["root"]);
        assert_eq!(tree.transfer_targets("algebra").unwrap(), ["math"]);
    }
    #[test]
    fn rejects_duplicate_and_empty_names() {
        assert!(
            node("root")
                .with_children(vec![node("same"), node("same")])
                .build(5)
                .is_err()
        );
        assert!(node("").build(5).is_err());
    }
}
