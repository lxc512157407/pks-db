//! 表级组合句柄。
//!
//! 该结构把存储引擎、索引插件和统计收集器组合在单个表级入口，避免继续扩张执行器状态。

use crate::entity::EntityDef;
use crate::error::PksResult;
use crate::plugin::IndexPlugin;
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};
use crate::storage::table::{StatsCollector, TableStats};
use std::sync::Arc;

/// 表级组合根。
pub struct TableHandle {
    entity: EntityDef,
    storage: Arc<dyn StorageBackend>,
    indexes: Vec<Arc<dyn IndexPlugin>>,
    stats: Arc<dyn StatsCollector>,
}

impl TableHandle {
    /// 创建表级句柄。
    pub fn new(
        entity: EntityDef,
        storage: Arc<dyn StorageBackend>,
        indexes: Vec<Arc<dyn IndexPlugin>>,
        stats: Arc<dyn StatsCollector>,
    ) -> Self {
        Self {
            entity,
            storage,
            indexes,
            stats,
        }
    }

    /// 返回表名。
    pub fn table_name(&self) -> &str {
        &self.entity.table_name
    }

    /// 返回索引插件数量。
    pub fn index_count(&self) -> usize {
        self.indexes.len()
    }

    /// 返回统计快照。
    pub fn stats(&self) -> TableStats {
        self.stats.snapshot()
    }

    /// 通过组合的存储引擎写入二进制行。
    pub fn insert_binary(&self, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.storage.insert_binary(self.table_name(), key, values)?;
        self.stats.record_write();
        Ok(())
    }

    /// 通过组合的存储引擎读取行。
    pub fn get(&self, key: i64) -> PksResult<Option<Arc<Row>>> {
        let row = self.storage.get(self.table_name(), key)?;
        self.stats.record_read();
        Ok(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::table::NoopStatsCollector;

    #[test]
    fn table_handle_exposes_composed_metadata() {
        let handle = TableHandle::new(
            EntityDef {
                table_name: "t".to_string(),
                ..Default::default()
            },
            Arc::new(crate::storage::BitcaskBackend::open_memory().expect("创建存储失败")),
            Vec::new(),
            Arc::new(NoopStatsCollector::default()),
        );
        assert_eq!(handle.table_name(), "t");
        assert_eq!(handle.index_count(), 0);
    }
}
