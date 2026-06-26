//! 向量存储管理器
//!
//! 高层封装，提供：
//! - 向量的插入、搜索、删除（维度校验）
//! - 元数据管理（二进制 KV，接口层 JSON 转换）
//! - 元数据过滤搜索（二进制匹配，无需 JSON 解析）
//! - 范围搜索、近重复检测
//! - 多引擎自动路由（HNSW ↔ IVF-PQ ↔ GPU）

mod core;
mod features;
mod features_helpers;
mod lifecycle;
mod meta;
mod search;
mod search_alt;
mod search_extra;
mod search_helpers;

pub use core::{SearchResult, VectorStore};
pub use meta::meta_lookup;
