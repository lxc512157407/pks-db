//! DSQP 执行器（Plan34 S4-批C：已整体迁 crates/pks-executor）
//!
//! 此处薄转发层保持全库 `crate::executor::X` 引用零改动。
//! cfg 面与 root 对齐：vector-search（diskann_ops/vector_ops/learning 等）、
//! graph、fulltext（hybrid_search）、spatial、ai-native（agent_memory 等）。

pub use pks_executor::aggregate;
pub use pks_executor::audit;
pub use pks_executor::cache;
pub use pks_executor::columnar_ops;
pub use pks_executor::compound;
pub use pks_executor::dedup_graph_altindex_camal;
pub use pks_executor::entity_persist;
pub use pks_executor::execution;
pub use pks_executor::field_security;
pub use pks_executor::intent_gate;
pub use pks_executor::paper_ops;
pub use pks_executor::pipeline;
pub use pks_executor::planner;
#[cfg(feature = "spatial")]
pub use pks_executor::spatial_ops;
pub use pks_executor::uid;
#[cfg(feature = "vector-search")]
pub use pks_executor::vector_ops;
#[cfg(feature = "fulltext")]
pub use pks_executor::hybrid_search;
#[cfg(feature = "vector-search")]
pub use pks_executor::learning;

// 顶层符号（原 executor/mod.rs pub use 面）
pub use pks_executor::{DsqpExecutor, JoinSpec, load_auto_id_from_file, save_auto_id_to_file};
pub use pks_executor::actuate::ActionType;
#[cfg(feature = "distributed")]
pub use pks_executor::init_distributed_hlc;

// Plan34 S4-批A：learner 已迁 engine 侧；此处转发保持
// `crate::executor::learner::X` 引用零改动（原 mod.rs 转发的迁移续链）。
pub use crate::engine::learner;
