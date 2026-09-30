//! R-Tree 索引插件
//!
//! 第一个走升级后 IndexPlugin trait 的"真索引插件"。
//! 后续 HNSW/DiskANN 逐步迁移到此 trait。
//!
//! 支持的列类型：TypedColumn::Point、TypedColumn::Rect
//! 查询能力：窗口查询、包含查询、KNN、半径查询
//!
//! Plan34 S4-批A 自 src/plugin/index_impl/rtree.rs 下沉：本 crate 已有
//! rtree 本体（S3-a3），插件与算法同域安家；根包 index_impl 原位 re-export
//! 保持 `crate::plugin::RTreeIndexPlugin` 调用面零改动。

use std::any::Any;

use pks_common::columnar_types::TypedColumn;
use pks_common::PksResult;
use pks_plugin_core::ext::PluginExt;
use pks_plugin_core::index::{IndexCapability, IndexHit, IndexPlugin, IndexQuery};
use pks_plugin_core::registry::Plugin;
use pks_plugin_core::types::PluginCategory;

use crate::rtree::geom::Mbr;
use crate::rtree::types::{RTreeConfig, RTreeIndex, RowId};

/// R-Tree 索引插件
pub struct RTreeIndexPlugin {
    config: RTreeConfig,
}

impl RTreeIndexPlugin {
    /// 使用指定配置创建
    pub fn new(config: RTreeConfig) -> Self {
        Self { config }
    }

    /// 使用默认配置创建
    pub fn new_default() -> Self {
        Self::new(RTreeConfig::default())
    }
}

impl Plugin for RTreeIndexPlugin {
    fn name(&self) -> &str {
        "index:pks.rtree"
    }

    fn version(&self) -> (u32, u32, u32) {
        (0, 1, 0)
    }

    fn category(&self) -> PluginCategory {
        PluginCategory::Index
    }
}

impl PluginExt for RTreeIndexPlugin {
    fn as_index_plugin(&self) -> Option<&dyn IndexPlugin> {
        Some(self)
    }
}

/// 能力常量（const，避免每次调用分配）
static CAPABILITIES: &[IndexCapability] = &[
    IndexCapability::Build,
    IndexCapability::Search,
    IndexCapability::Knn,
    IndexCapability::Persist,
    IndexCapability::StreamingUpd,
];

static SUPPORTED_TYPES: &[&str] = &["point", "rect"];

impl IndexPlugin for RTreeIndexPlugin {
    fn index_type(&self) -> &str {
        "rtree"
    }

    fn capabilities(&self) -> &'static [IndexCapability] {
        CAPABILITIES
    }

    fn supported_column_types(&self) -> &'static [&'static str] {
        SUPPORTED_TYPES
    }

    fn build(
        &self,
        column: &TypedColumn,
        row_ids: &[u64],
    ) -> PksResult<Box<dyn Any + Send + Sync>> {
        let tree = match column {
            TypedColumn::Point(points) => {
                RTreeIndex::build_from_points(points, row_ids, self.config.clone())
            }
            TypedColumn::Rect(rects) => {
                RTreeIndex::build_from_rects(rects, row_ids, self.config.clone())
            }
            other => {
                return Err(pks_common::PksError::ValidationError(
                    pks_common::i18n::msg(
                        "R-Tree supports only Point/Rect columns, got {0:?}",
                        &[&format!("{:?}", other.column_type())],
                    ),
                ));
            }
        };
        Ok(Box::new(tree))
    }

    fn search(&self, index: &dyn Any, query: &IndexQuery<'_>) -> PksResult<Vec<IndexHit>> {
        let tree = index.downcast_ref::<RTreeIndex>().ok_or_else(|| {
            pks_common::PksError::StorageError(pks_common::i18n::msg("index type mismatch, expected RTreeIndex", &[]).into())
        })?;

        // 按查询类型分派
        if let Some(rect) = query.query_mbr {
            // 窗口查询
            let mbr = Mbr::from_rect(rect);
            let hits: Vec<RowId> = tree.search_window(&mbr);
            Ok(hits
                .into_iter()
                .map(|id| IndexHit {
                    row_id: id,
                    score: None,
                })
                .collect())
        } else if let Some(point) = query.query_point {
            if let Some(k) = query.top_k {
                // KNN
                let hits = tree.search_knn([point[0] as f32, point[1] as f32], k);
                Ok(hits
                    .into_iter()
                    .map(|(id, score)| IndexHit {
                        row_id: id,
                        score: Some(score),
                    })
                    .collect())
            } else if let Some(r) = query.radius {
                // 半径查询
                let hits = tree.search_radius([point[0] as f32, point[1] as f32], r);
                Ok(hits
                    .into_iter()
                    .map(|(id, score)| IndexHit {
                        row_id: id,
                        score: Some(score),
                    })
                    .collect())
            } else {
                // 包含查询
                let hits = tree.search_contains([point[0] as f32, point[1] as f32]);
                Ok(hits
                    .into_iter()
                    .map(|id| IndexHit {
                        row_id: id,
                        score: None,
                    })
                    .collect())
            }
        } else {
            Err(pks_common::PksError::StorageError(
                pks_common::i18n::msg("R-Tree query requires query_mbr or query_point", &[]).into(),
            ))
        }
    }

    fn persist(&self, index: &dyn Any, path: &std::path::Path) -> PksResult<()> {
        let tree = index.downcast_ref::<RTreeIndex>().ok_or_else(|| {
            pks_common::PksError::StorageError(pks_common::i18n::msg("index type mismatch, expected RTreeIndex", &[]).into())
        })?;
        tree.save_to_path(path).map_err(pks_common::PksError::StorageError)
    }

    fn load(&self, path: &std::path::Path) -> PksResult<Box<dyn Any + Send + Sync>> {
        let tree = RTreeIndex::load_from_path(path)
            .map_err(pks_common::PksError::StorageError)?;
        Ok(Box::new(tree))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pks_plugin_core::registry::PluginRegistry;
    use std::sync::Arc;

    #[test]
    fn test_plugin_metadata() {
        let plugin = RTreeIndexPlugin::new_default();
        assert_eq!(plugin.name(), "index:pks.rtree");
        assert_eq!(plugin.version(), (0, 1, 0));
        assert_eq!(plugin.category(), PluginCategory::Index);
        assert_eq!(plugin.index_type(), "rtree");
        assert!(plugin.capabilities().contains(&IndexCapability::Build));
        assert!(plugin.capabilities().contains(&IndexCapability::Search));
        assert!(plugin.capabilities().contains(&IndexCapability::Knn));
        assert!(plugin.capabilities().contains(&IndexCapability::Persist));
        assert!(plugin.capabilities().contains(&IndexCapability::StreamingUpd));
        assert!(plugin.supported_column_types().contains(&"point"));
        assert!(plugin.supported_column_types().contains(&"rect"));
    }

    #[test]
    fn test_plugin_registration() {
        let registry = PluginRegistry::new();
        registry
            .register(Arc::new(RTreeIndexPlugin::new_default()))
            .expect("R-Tree 插件注册应成功");
        assert!(registry.contains("index:pks.rtree"));
    }

    #[test]
    fn test_plugin_build_and_search_points() {
        let plugin = RTreeIndexPlugin::new_default();

        // 构建测试数据
        let points = vec![[0.0, 0.0], [1.0, 1.0], [2.0, 2.0], [3.0, 3.0], [5.0, 5.0]];
        let row_ids: Vec<u64> = vec![0, 1, 2, 3, 4];
        let column = TypedColumn::Point(points.clone());

        // build
        let index = plugin.build(&column, &row_ids).expect("build 应成功");

        // 窗口查询
        let query = IndexQuery {
            column: &column,
            query_mbr: Some([0.0, 0.0, 2.5, 2.5]),
            query_point: None,
            top_k: None,
            radius: None,
        };
        let hits = plugin
            .search(index.as_ref(), &query)
            .expect("search 应成功");
        assert_eq!(hits.len(), 3); // (0,0)(1,1)(2,2)
    }

    #[test]
    fn test_plugin_build_rejects_wrong_type() {
        let plugin = RTreeIndexPlugin::new_default();
        let column = TypedColumn::I32(std::sync::Arc::new(vec![1, 2, 3]));
        let result = plugin.build(&column, &[0, 1, 2]);
        assert!(result.is_err());
    }

    #[test]
    fn test_plugin_persist_load_roundtrip() {
        let plugin = RTreeIndexPlugin::new_default();
        let points = vec![[0.0, 0.0], [1.0, 1.0], [2.0, 2.0], [3.0, 3.0]];
        let row_ids: Vec<u64> = vec![0, 1, 2, 3];
        let column = TypedColumn::Point(points);

        // build
        let index = plugin.build(&column, &row_ids).expect("build 应成功");

        // persist
        let tmp = tempfile::NamedTempFile::new().unwrap();
        plugin
            .persist(index.as_ref(), tmp.path())
            .expect("persist 应成功");

        // load
        let loaded = plugin.load(tmp.path()).expect("load 应成功");

        // 验证查询结果一致
        let query = IndexQuery {
            column: &column,
            query_mbr: Some([0.0, 0.0, 2.5, 2.5]),
            query_point: None,
            top_k: None,
            radius: None,
        };
        let original_hits = plugin
            .search(index.as_ref(), &query)
            .expect("原始 search 应成功");
        let loaded_hits = plugin
            .search(loaded.as_ref(), &query)
            .expect("加载后 search 应成功");
        assert_eq!(loaded_hits.len(), original_hits.len());
    }
}
