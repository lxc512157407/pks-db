//! Plan 9 测试迁移：storage::table::handle 集成测试（迁移自 src/storage/table/handle.rs）。
//!
//! 验证 TableHandle 把存储后端、索引插件、统计收集器组合后，
//! 暴露出的元数据（表名、索引数）符合构造时的输入。

use pks_db::entity::EntityDef;
use pks_db::storage::BitcaskBackend;
use pks_db::storage::table::NoopStatsCollector;
use pks_db::storage::table::TableHandle;
use std::sync::Arc;

/// 构造 TableHandle 后，table_name 与 index_count 应反映传入参数。
#[test]
fn table_handle_exposes_composed_metadata() {
    // Arrange — 内存后端 + 空索引列表 + Noop 统计
    let handle = TableHandle::new(
        EntityDef {
            table_name: "t".to_string(),
        cluster_by: None,
            ..Default::default()
        },
        Arc::new(BitcaskBackend::open_memory().expect("创建存储失败")),
        Vec::new(),
        Arc::new(NoopStatsCollector::default()),
    );

    // Act & Assert
    assert_eq!(handle.table_name(), "t");
    assert_eq!(handle.index_count(), 0);
}
