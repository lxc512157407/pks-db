//! 索引插件 trait — 索引类型的可插拔扩展
//!
//! 统一抽象不同索引类型（R-Tree、HNSW、DiskANN、BM25 等）。
//! R-Tree 是第一个走此 trait 的"真索引插件"，后续 HNSW/DiskANN 逐步迁移。

use crate::error::PksResult;
use crate::plugin::registry::Plugin;
use crate::storage::columnar_store::types::TypedColumn;
use std::any::Any;

/// 索引能力声明
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexCapability {
    /// 支持批量构建
    Build,
    /// 支持查询
    Search,
    /// 支持最近邻
    Knn,
    /// 支持持久化
    Persist,
    /// 支持流式增删
    StreamingUpd,
}

/// 索引查询统一入参（tagged union，各插件按需解析）
pub struct IndexQuery<'a> {
    /// 源数据列
    pub column: &'a TypedColumn,
    /// R-Tree 窗口查询：[xmin, ymin, xmax, ymax]
    pub query_mbr: Option<[f64; 4]>,
    /// R-Tree KNN / 包含查询：[x, y]
    pub query_point: Option<[f64; 2]>,
    /// KNN 的 k 值
    pub top_k: Option<usize>,
    /// 半径查询的半径
    pub radius: Option<f64>,
}

/// 索引命中结果
#[derive(Debug, Clone)]
pub struct IndexHit {
    pub row_id: u64,
    pub score: Option<f64>,
}

/// 索引插件接口（trait object 安全）
///
/// 升级自原空壳 trait，新增能力声明 + build/search/persist 方法。
/// 新方法均有默认实现（返回 NotImplemented），确保向后兼容。
pub trait IndexPlugin: Plugin {
    /// 索引类型名称（如 "rtree"、"hnsw"、"bm25"）
    fn index_type(&self) -> &str;

    /// 声明支持的能力
    fn capabilities(&self) -> &'static [IndexCapability] {
        &[]
    }

    /// 支持的列类型（如 ["point", "rect"]）
    fn supported_column_types(&self) -> &'static [&'static str] {
        &[]
    }

    /// 批量构建索引（返回类型擦除的索引实例）
    fn build(
        &self,
        _column: &TypedColumn,
        _row_ids: &[u64],
    ) -> PksResult<Box<dyn Any + Send + Sync>> {
        Err(crate::error::PksError::NotImplemented(format!(
            "索引 '{}' 不支持 build",
            self.index_type()
        )))
    }

    /// 查询
    fn search(
        &self,
        _index: &dyn Any,
        _query: &IndexQuery<'_>,
    ) -> PksResult<Vec<IndexHit>> {
        Err(crate::error::PksError::NotImplemented(format!(
            "索引 '{}' 不支持 search",
            self.index_type()
        )))
    }

    /// 持久化
    fn persist(
        &self,
        _index: &dyn Any,
        _path: &std::path::Path,
    ) -> PksResult<()> {
        Err(crate::error::PksError::NotImplemented(format!(
            "索引 '{}' 不支持 persist",
            self.index_type()
        )))
    }

    /// 加载
    fn load(
        &self,
        _path: &std::path::Path,
    ) -> PksResult<Box<dyn Any + Send + Sync>> {
        Err(crate::error::PksError::NotImplemented(format!(
            "索引 '{}' 不支持 load",
            self.index_type()
        )))
    }
}
