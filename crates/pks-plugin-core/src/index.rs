//! 索引插件 trait — 索引类型的可插拔扩展
//!
//! 统一抽象不同索引类型（R-Tree、HNSW、DiskANN、BM25 等）。
//! R-Tree 是第一个走此 trait 的"真索引插件"，后续 HNSW/DiskANN 逐步迁移。

use pks_common::error::PksResult;
use crate::registry::Plugin;
use pks_common::columnar_types::TypedColumn;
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
        Err(pks_common::error::PksError::NotImplemented(format!(
            "index '{}' does not support build",
            self.index_type()
        )))
    }

    /// 查询
    fn search(&self, _index: &dyn Any, _query: &IndexQuery<'_>) -> PksResult<Vec<IndexHit>> {
        Err(pks_common::error::PksError::NotImplemented(format!(
            "index '{}' does not support search",
            self.index_type()
        )))
    }

    /// 持久化
    fn persist(&self, _index: &dyn Any, _path: &std::path::Path) -> PksResult<()> {
        Err(pks_common::error::PksError::NotImplemented(format!(
            "index '{}' does not support persist",
            self.index_type()
        )))
    }

    /// 加载
    fn load(&self, _path: &std::path::Path) -> PksResult<Box<dyn Any + Send + Sync>> {
        Err(pks_common::error::PksError::NotImplemented(format!(
            "index '{}' does not support load",
            self.index_type()
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn int32_col(vals: &[i32]) -> TypedColumn {
        TypedColumn::I32(Arc::new(vals.to_vec()))
    }

    /// IndexCapability 变体完整性
    #[test]
    fn test_index_capability_variants() {
        let _ = IndexCapability::Build;
        let _ = IndexCapability::Search;
        let _ = IndexCapability::Knn;
        let _ = IndexCapability::Persist;
        let _ = IndexCapability::StreamingUpd;

        assert_eq!(IndexCapability::Build, IndexCapability::Build);
        assert_ne!(IndexCapability::Build, IndexCapability::Search);
    }

    /// IndexQuery 默认构造
    #[test]
    fn test_index_query_default() {
        let col = int32_col(&[1, 2, 3]);

        let query = IndexQuery {
            column: &col,
            query_mbr: None,
            query_point: None,
            top_k: None,
            radius: None,
        };

        assert_eq!(query.column.len(), 3);
        assert!(query.query_mbr.is_none());
        assert!(query.query_point.is_none());
        assert!(query.radius.is_none());
    }

    /// IndexQuery 带窗口查询构造
    #[test]
    fn test_index_query_with_mbr() {
        let col = int32_col(&[]);
        let mbr = [0.0, 0.0, 100.0, 100.0];

        let query = IndexQuery {
            column: &col,
            query_mbr: Some(mbr),
            query_point: None,
            top_k: None,
            radius: None,
        };

        assert_eq!(query.query_mbr, Some(mbr));
        assert_eq!(query.column.len(), 0);
    }

    /// IndexQuery 带 KNN 查询构造
    #[test]
    fn test_index_query_with_knn() {
        let col = int32_col(&[7]);
        let point = [1.0, 2.0];

        let query = IndexQuery {
            column: &col,
            query_mbr: None,
            query_point: Some(point),
            top_k: Some(10),
            radius: None,
        };

        assert_eq!(query.query_point, Some(point));
        assert_eq!(query.top_k, Some(10));
        assert_eq!(query.radius, None);
    }

    /// IndexQuery 半径查询
    #[test]
    fn test_index_query_with_radius() {
        let col = int32_col(&[7]);

        let query = IndexQuery {
            column: &col,
            query_mbr: None,
            query_point: Some([3.0, 4.0]),
            top_k: None,
            radius: Some(5.0),
        };

        assert_eq!(query.radius, Some(5.0));
        assert!(query.top_k.is_none());
    }

    /// IndexHit 构造与字段
    #[test]
    fn test_index_hit_construction() {
        let hit = IndexHit {
            row_id: 42,
            score: Some(0.95),
        };

        assert_eq!(hit.row_id, 42);
        assert_eq!(hit.score, Some(0.95));
    }

    /// IndexHit 无 score 情况
    #[test]
    fn test_index_hit_without_score() {
        let hit = IndexHit {
            row_id: 100,
            score: None,
        };

        assert_eq!(hit.row_id, 100);
        assert!(hit.score.is_none());
    }
}
