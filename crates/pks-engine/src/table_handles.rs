//! 表级组合句柄接入。
//!
//! `PksDb::create_table` 在注册 schema 后创建 TableHandle，让表级存储、索引和统计组合进入生产路径。

use std::sync::Arc;

use crate::entity::EntityDef;
use crate::storage::table::{NoopStatsCollector, TableHandle};

use super::PksDb;

impl PksDb {
    /// 获取表级组合句柄。
    pub fn get_table_handle(&self, table: &str) -> Option<Arc<TableHandle>> {
        self.table_handles
            .get(table)
            .map(|entry| Arc::clone(&entry))
    }

    /// 为已注册表创建组合句柄。
    pub(crate) fn register_table_handle(&self, entity: EntityDef) {
        let table_name = entity.table_name.clone();
        let handle = TableHandle::new(
            entity,
            Arc::clone(&self.storage),
            Vec::new(),
            Arc::new(NoopStatsCollector::default()),
        );
        self.table_handles.insert(table_name, Arc::new(handle));
    }

    /// 移除表级组合句柄（drop_table 时调用，避免泄漏指向已删表的 stale handle）。
    pub(crate) fn remove_table_handle(&self, table: &str) {
        self.table_handles.remove(table);
    }
}


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod table_handles_tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};

    fn make_entity(name: &str) -> EntityDef {
        EntityDef {
            table_name: name.into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn get_table_handle_missing_returns_none() {
        let db = PksDb::open_memory().unwrap();
        assert!(db.get_table_handle("nonexistent").is_none());
    }
}
