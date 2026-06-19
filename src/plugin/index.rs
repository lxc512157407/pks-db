//! 索引插件 trait — 索引类型的可插拔扩展
//!
//! 预留接口：不同索引类型（HNSW、DiskANN、IVF 等）的统一抽象。
//! 当前为占位实现，Tier 1 不做具体逻辑。

use crate::plugin::registry::Plugin;

/// 索引插件接口
pub trait IndexPlugin: Plugin {
    /// 索引类型名称（如 "hnsw"、"diskann"、"bm25"）
    fn index_type(&self) -> &str;
}
