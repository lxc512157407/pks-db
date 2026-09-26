//! `crate::executor` 别名模块（自 lib/mod.rs 内联块 1:1 下沉，路径零改动）。

// 自指别名：域内 `crate::executor::X` root 时代路径零改动。
// glob（pub use crate::*）自引用会与模块名冲突被丢弃，显式列符号。
pub use crate::{DsqpExecutor, JoinSpec, load_auto_id_from_file, save_auto_id_to_file};
#[cfg(feature = "distributed")]
pub use crate::DISTRIBUTED_HLC;
pub use crate::actuate::ActionType;
pub use crate::{aggregate, audit, cache, columnar_ops, compound, dedup_graph_altindex_camal, execution, planner};
pub use crate::join;
pub use crate::{entity_persist, field_security, paper_ops, pipeline, secondary_index, uid};
#[cfg(feature = "vector-search")]
pub use crate::vector_ops;
#[cfg(feature = "vector-search")]
pub use crate::learning;
#[cfg(feature = "graph")]
pub use crate::{graph_ops, graph_query, graph_rag, kg_ops, kg_reasoning};
#[cfg(feature = "fulltext")]
pub use crate::hybrid_search;
#[cfg(feature = "spatial")]
pub use crate::spatial_ops;
#[cfg(feature = "ai-native")]
pub use crate::agent_memory;
