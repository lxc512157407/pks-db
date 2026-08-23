//! pks-graph — PKS-DB 图域 crate（Plan34 S3-a2）
//!
//! 内容：graph_rag / graph_store / graph_stream / kg_reasoner 四模块整域迁入
//! （src/storage/ 嵌套层保持，域内 `crate::storage::graph_*` 路径形态不变）。
//! 根包 `src/storage/{graph_rag,graph_store,graph_stream,kg_reasoner}/mod.rs`
//! 薄 re-export shim 保持全库旧路径零改动。
//! 铁律：错误经 pks_common::error（crate 根别名 `crate::error` 兼容域内引用），
//! 列值契约经 pks_common::column_value，不依赖根包任何业务域。

pub mod plugin;
pub mod storage;

pub use pks_common::error;
pub use pks_common::error::{PksError, PksResult};
