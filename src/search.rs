//! 组织文本切块、向量化和相似度排序，为检索与记忆模块提供共享能力。

pub mod chunking;
pub mod embedding;
pub mod vector_search;
pub use chunking as chunk;
pub use embedding as embed;
pub use vector_search as search;
