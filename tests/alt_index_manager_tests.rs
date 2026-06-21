//! Plan 9 测试迁移：alt_index::manager 集成测试（迁移自 src/storage/alt_index/manager.rs）。
//!
//! 验证 AltIndexManager 的 get_or_create / get_mut / list 行为，以及
//! 委托给底层 AltIndex 的 insert/build/lookup 路径正确连通。

use pks_db::storage::alt_index::{AltIndexConfig, AltIndexManager};

/// 注册命名索引后，应能通过同一句柄写入并查回数据，且出现在索引清单中。
#[test]
fn alt_index_manager_creates_lookups_and_lists() {
    // Arrange — 构造空管理器与默认配置
    let mut mgr = AltIndexManager::new();

    // Act — 创建实例并写入一条 (key=1 → pos=100)
    mgr.get_or_create("users", AltIndexConfig::default());
    {
        let idx = mgr.get_mut("users").expect("已创建的索引应存在");
        idx.insert(1, 100);
        idx.build();
    }

    // Assert — 查回值与索引清单都符合预期
    let idx = mgr.get_mut("users").expect("已创建的索引应存在");
    assert_eq!(idx.lookup(1), Some(100));
    assert!(mgr.list().contains(&"users"));
}
