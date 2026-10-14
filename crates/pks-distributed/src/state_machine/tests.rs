use super::*;
use crate::storage::wal::{TxnId, WalEntry, WalLsn, WalOpType};

// 测试用 mock 存储后端
struct MockStorage;

impl StorageBackend for MockStorage {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn open(&self, _path: &std::path::Path) -> PksResult<()> {
        Ok(())
    }
    fn create_table(&self, _entity: &crate::entity::EntityDef) -> PksResult<()> {
        Ok(())
    }
    fn drop_table(&self, _table: &str) -> PksResult<()> {
        Ok(())
    }
    fn insert_binary(
        &self,
        _table: &str,
        _key: i64,
        _values: &[crate::storage::pks_backend::CompactValue],
    ) -> PksResult<()> {
        Ok(())
    }
    fn get_raw(&self, _table: &str, _key: i64) -> PksResult<Option<std::sync::Arc<Vec<u8>>>> {
        Ok(None)
    }
    fn get(
        &self,
        _table: &str,
        _key: i64,
    ) -> PksResult<Option<std::sync::Arc<crate::storage::pks_backend::Row>>> {
        Ok(None)
    }
    fn update_binary(
        &self,
        _table: &str,
        _key: i64,
        _updates: &[crate::storage::pks_backend::CompactValue],
    ) -> PksResult<()> {
        Ok(())
    }
    fn update(
        &self,
        _table: &str,
        _key: i64,
        _values: std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        Ok(())
    }
    fn update_atomic(
        &self,
        _table: &str,
        _key: i64,
        _atomic_data: &std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        Ok(())
    }
    fn delete_binary(&self, _table: &str, _key: i64) -> PksResult<()> {
        Ok(())
    }
    fn scan_raw(&self, _table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        Ok(Vec::new())
    }
    fn scan(&self, _table: &str) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_projected(
        &self,
        _table: &str,
        _fields: &[String],
    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_filtered(
        &self,
        _table: &str,
        _filters: &std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn scan_range(
        &self,
        _table: &str,
        _start: i64,
        _end: i64,
    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        Ok(Vec::new())
    }
    fn count(&self, _table: &str) -> PksResult<u64> {
        Ok(0)
    }
    fn flush(&self) -> PksResult<()> {
        Ok(())
    }
    fn begin(&self, _txn_id: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
        Ok(crate::storage::pks_backend::Transaction {
            txn_id: _txn_id.to_string(),
            status: crate::storage::pks_backend::TransactionStatus::Active,
            snapshot: std::collections::HashMap::new(),
            begin_ts: 0,
            commit_ts: None,
            isolation_level: Default::default(),
        })
    }
    fn commit(&self, _txn_id: &str) -> PksResult<()> {
        Ok(())
    }
    fn rollback(&self, _txn_id: &str) -> PksResult<()> {
        Ok(())
    }
    fn rename_table(&self, _old_name: &str, _new_name: &str) -> PksResult<()> {
        Ok(())
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// apply_wal_entry 分支覆盖补强（345→目标 70%+）
// ═══════════════════════════════════════════════════════════════════════════

/// 测试 Commit 分支
#[test]
fn state_machine_apply_commit() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    let entry = WalEntry::new(
        WalLsn(1),
        TxnId(100),
        WalLsn(0),
        WalOpType::Commit,
        "test".into(),
        0,
        vec![],
    );
    let raft_entry = RaftLogEntry::new(1, 1, entry);
    sm.apply(&raft_entry).unwrap();
}

/// 测试 Abort 分支
#[test]
fn state_machine_apply_abort() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    let entry = WalEntry::new(
        WalLsn(1),
        TxnId(100),
        WalLsn(0),
        WalOpType::Abort,
        "test".into(),
        0,
        vec![],
    );
    let raft_entry = RaftLogEntry::new(1, 1, entry);
    sm.apply(&raft_entry).unwrap();
}

/// 测试 Begin 分支
#[test]
fn state_machine_apply_begin() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    let entry = WalEntry::new(
        WalLsn(1),
        TxnId(100),
        WalLsn(0),
        WalOpType::Begin,
        "test".into(),
        0,
        vec![],
    );
    let raft_entry = RaftLogEntry::new(1, 1, entry);
    sm.apply(&raft_entry).unwrap();
}

/// 测试 CreateTable 分支
#[test]
fn state_machine_apply_create_table() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    let entity = crate::entity::EntityDef {
        table_name: "test_table".into(),
        ..Default::default()
    };
    let entity_json = serde_json::to_vec(&entity).unwrap();
    let entry = WalEntry::new(
        WalLsn(1),
        TxnId(0),
        WalLsn(0),
        WalOpType::CreateTable,
        "test_table".into(),
        0,
        entity_json,
    );
    let raft_entry = RaftLogEntry::new(1, 1, entry);
    sm.apply(&raft_entry).unwrap();
}

/// 测试 DropTable 分支（普通表）
#[test]
fn state_machine_apply_drop_table() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    let entry = WalEntry::new(
        WalLsn(1),
        TxnId(0),
        WalLsn(0),
        WalOpType::DropTable,
        "test_table".into(),
        0,
        vec![],
    );
    let raft_entry = RaftLogEntry::new(1, 1, entry);
    sm.apply(&raft_entry).unwrap();
}

/// 测试 Checkpoint 分支（应跳过）
#[test]
fn state_machine_apply_checkpoint() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    let entry = WalEntry::new(
        WalLsn(1),
        TxnId(0),
        WalLsn(0),
        WalOpType::Checkpoint,
        "".into(),
        0,
        vec![],
    );
    let raft_entry = RaftLogEntry::new(1, 1, entry);
    sm.apply(&raft_entry).unwrap();
}

/// 测试 ColdBlockEviction 分支（应跳过）
#[test]
fn state_machine_apply_cold_block_eviction() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    let entry = WalEntry::new(
        WalLsn(1),
        TxnId(0),
        WalLsn(0),
        WalOpType::ColdBlockEviction,
        "".into(),
        0,
        vec![],
    );
    let raft_entry = RaftLogEntry::new(1, 1, entry);
    sm.apply(&raft_entry).unwrap();
}

/// 测试 recover_from_wal_entries 重放路径
#[test]
fn state_machine_recover_from_wal_entries() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    let entries = vec![
        WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t1".into(),
            1,
            vec![],
        ),
        WalEntry::new(
            WalLsn(2),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t2".into(),
            2,
            vec![],
        ),
        // Checkpoint 应被跳过
        WalEntry::new(
            WalLsn(3),
            TxnId(0),
            WalLsn(0),
            WalOpType::Checkpoint,
            "".into(),
            0,
            vec![],
        ),
    ];
    let count = sm.recover_from_wal_entries(&entries);
    assert_eq!(count, 2, "应跳过 Checkpoint");
    assert_eq!(sm.last_applied().index, 2);
}

#[test]
fn state_machine_apply_advances_index() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    let entry = RaftLogEntry::new(
        1,
        1,
        WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "test".into(),
            1,
            vec![],
        ),
    );
    sm.apply(&entry).unwrap();
    assert_eq!(sm.last_applied().index, 1);
    assert_eq!(sm.last_applied().term, 1);
}

#[test]
fn state_machine_idempotent_apply() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    let entry = RaftLogEntry::new(
        1,
        5,
        WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "test".into(),
            1,
            vec![],
        ),
    );
    sm.apply(&entry).unwrap();
    assert_eq!(sm.last_applied().index, 5);

    // 再次 apply 同一条 → 幂等跳过
    sm.apply(&entry).unwrap();
    assert_eq!(sm.last_applied().index, 5);
}

#[test]
fn state_machine_snapshot_restore() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    // Apply 一些日志
    for i in 1..=10 {
        let entry = RaftLogEntry::new(
            1,
            i,
            WalEntry::new(
                WalLsn(i),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "test".into(),
                i as i64,
                vec![],
            ),
        );
        sm.apply(&entry).unwrap();
    }

    // 创建快照
    let snapshot = sm.create_snapshot().unwrap();
    assert_eq!(snapshot.last_included_index, 10);

    // 从快照恢复（新状态机）
    let sm2 = PksDbStateMachine::new(Arc::new(MockStorage) as Arc<dyn StorageBackend>);
    sm2.restore_snapshot(&snapshot).unwrap();
    assert_eq!(sm2.last_applied().index, 10);
}

// ─── ParallelApplier 测试（ParallelRaft Phase 3） ──────────────────

fn make_parallel_applier() -> ParallelApplier {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let inner: Arc<dyn RaftStateMachine> = Arc::new(PksDbStateMachine::new(storage));
    ParallelApplier::new(inner)
}

#[test]
fn parallel_applier_sequential_apply() {
    // 顺序提交 3 条日志，应立即 Apply
    let applier = make_parallel_applier();

    for i in 1..=3u64 {
        let entry = RaftLogEntry::new(
            1,
            i,
            WalEntry::new(
                WalLsn(i),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "test".into(),
                i as i64,
                vec![],
            ),
        );
        applier.submit(&entry).unwrap();
    }

    assert_eq!(applier.applied_position().index, 3);
    assert_eq!(applier.pending_len(), 0);

    let (immediate, buffered, drained) = applier.stats();
    assert_eq!(immediate, 3);
    assert_eq!(buffered, 0);
    assert_eq!(drained, 0);
}

#[test]
fn parallel_applier_hole_buffering() {
    // 提交 index=1，然后跳到 index=3（hole）→ index=3 应进入 pending
    let applier = make_parallel_applier();

    let e1 = RaftLogEntry::new(
        1,
        1,
        WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "test".into(),
            1,
            vec![],
        ),
    );
    applier.submit(&e1).unwrap();
    assert_eq!(applier.applied_position().index, 1);
    assert_eq!(applier.pending_len(), 0);

    // 提交 index=3（跳过 2）→ 应缓冲
    let e3 = RaftLogEntry::new(
        1,
        3,
        WalEntry::new(
            WalLsn(3),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "test".into(),
            3,
            vec![],
        ),
    );
    applier.submit(&e3).unwrap();
    assert_eq!(applier.applied_position().index, 1); // 仍为 1
    assert_eq!(applier.pending_len(), 1); // index=3 在 pending

    // 提交 index=2 → 立即 Apply + drain index=3
    let e2 = RaftLogEntry::new(
        1,
        2,
        WalEntry::new(
            WalLsn(2),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "test".into(),
            2,
            vec![],
        ),
    );
    applier.submit(&e2).unwrap();
    assert_eq!(applier.applied_position().index, 3); // 推进到 3
    assert_eq!(applier.pending_len(), 0); // pending 清空

    let (immediate, buffered, drained) = applier.stats();
    assert_eq!(immediate, 2); // index=1, 2 立即 Apply
    assert_eq!(buffered, 1); // index=3 缓冲
    assert_eq!(drained, 1); // index=3 从 pending drain
}

#[test]
fn parallel_applier_idempotent() {
    // 重复提交同一条 → 跳过
    let applier = make_parallel_applier();

    let e1 = RaftLogEntry::new(
        1,
        1,
        WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "test".into(),
            1,
            vec![],
        ),
    );
    applier.submit(&e1).unwrap();
    assert_eq!(applier.applied_position().index, 1);

    // 重复提交 → 幂等
    applier.submit(&e1).unwrap();
    assert_eq!(applier.applied_position().index, 1);

    let (immediate, _, _) = applier.stats();
    assert_eq!(immediate, 1); // 只统计一次
}

#[test]
fn parallel_applier_multi_hole_chain() {
    // 复杂场景：1 → 5 → 3 → 2 → 4，验证最终全部 Apply
    let applier = make_parallel_applier();

    let entries: Vec<(u64, i64)> = vec![(1, 1), (5, 5), (3, 3), (2, 2), (4, 4)];

    for (idx, key) in &entries {
        let e = RaftLogEntry::new(
            1,
            *idx,
            WalEntry::new(
                WalLsn(*idx),
                TxnId(0),
                WalLsn(0),
                WalOpType::Insert,
                "test".into(),
                *key,
                vec![],
            ),
        );
        applier.submit(&e).unwrap();
    }

    assert_eq!(applier.applied_position().index, 5);
    assert_eq!(applier.pending_len(), 0);
}

// ═══════════════════════════════════════════════════════════════════════════
// ACL apply 分支 + setter/hook 注入路径补强
// ═══════════════════════════════════════════════════════════════════════════

fn acl_entry(op: WalOpType, table: &str, data: Vec<u8>) -> RaftLogEntry {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let idx = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    RaftLogEntry::new(
        1,
        idx,
        WalEntry::new(WalLsn(idx), TxnId(0), WalLsn(0), op, table.into(), 0, data),
    )
}

/// CreateRole → RoleRegistry.create_role（注入 registry 后生效）
#[test]
fn state_machine_apply_create_role_with_registry() {
    use crate::auth::rbac::{Role, RoleRegistry};
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);
    let registry = Arc::new(RoleRegistry::default());
    sm.set_role_registry(registry.clone());

    let role = Role {
        name: "writer".into(),
        permissions: vec![],
        is_builtin: false,
    };
    let data = serde_json::to_vec(&role).unwrap();
    sm.apply(&acl_entry(WalOpType::CreateRole, "", data)).unwrap();
    assert!(registry.get("writer").is_some(), "CreateRole apply 后角色应注册");
}

/// CreateRole 无 registry → 跳过（Ok，不报错）
#[test]
fn state_machine_apply_create_role_no_registry_skip() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    use crate::auth::rbac::Role;
    let role = Role {
        name: "writer".into(),
        permissions: vec![],
        is_builtin: false,
    };
    let data = serde_json::to_vec(&role).unwrap();
    sm.apply(&acl_entry(WalOpType::CreateRole, "", data)).unwrap();
}

/// DropRole → registry.drop_role
#[test]
fn state_machine_apply_drop_role_with_registry() {
    use crate::auth::rbac::{Role, RoleRegistry};
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);
    let registry = Arc::new(RoleRegistry::default());
    sm.set_role_registry(registry.clone());

    registry
        .create_role(Role {
            name: "temp".into(),
            permissions: vec![],
            is_builtin: false,
        })
        .unwrap();
    sm.apply(&acl_entry(WalOpType::DropRole, "", b"temp".to_vec()))
        .unwrap();
    assert!(registry.get("temp").is_none(), "DropRole apply 后角色应移除");
}

/// GrantPermission / RevokePermission → registry 授权链
#[test]
fn state_machine_apply_grant_revoke_permission() {
    use crate::auth::rbac::{Permission, Privilege, Resource, Role, RoleRegistry};
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);
    let registry = Arc::new(RoleRegistry::default());
    sm.set_role_registry(registry.clone());

    registry
        .create_role(Role {
            name: "app".into(),
            permissions: vec![],
            is_builtin: false,
        })
        .unwrap();

    // Grant：(role_name, Permission)
    let perm = Permission {
        privilege: Privilege::Select,
        resource: Resource::Table("t1".into()),
        grantable: false,
    };
    let grant_data = serde_json::to_vec(&("app".to_string(), perm)).unwrap();
    sm.apply(&acl_entry(WalOpType::GrantPermission, "", grant_data))
        .unwrap();
    let granted = registry.get("app").unwrap();
    assert_eq!(granted.permissions.len(), 1, "Grant apply 后应有 1 条权限");

    // Revoke：(role_name, Privilege, Resource)
    let revoke_data =
        serde_json::to_vec(&("app".to_string(), Privilege::Select, Resource::Table("t1".into())))
            .unwrap();
    sm.apply(&acl_entry(WalOpType::RevokePermission, "", revoke_data))
        .unwrap();
    let revoked = registry.get("app").unwrap();
    assert_eq!(revoked.permissions.len(), 0, "Revoke apply 后权限应收回");
}

/// ShardConfigChange → shard_config_hook 回调（注入后生效；未注入仅 warn）
#[test]
fn state_machine_apply_shard_config_change() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);

    // 未注入 hook：不 panic、路由未切换（warn 分支）
    let bad = acl_entry(WalOpType::ShardConfigChange, "", vec![0xFF; 8]);
    sm.apply(&bad).unwrap(); // 反序列化失败 → warn 跳过

    // 注入 hook + 合法 payload：回调应触发
    let fired = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fired2 = fired.clone();
    sm.set_shard_config_hook(move |_cfg, _map| {
        fired2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    });

    let config = super::super::shard_router::ShardConfig::default();
    let map = super::super::shard_router::ShardMap::default();
    let data = serde_json::to_vec(&(config, map)).unwrap();
    sm.apply(&acl_entry(WalOpType::ShardConfigChange, "", data))
        .unwrap();
    assert_eq!(
        fired.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "ShardConfigChange apply 应触发 hook 回调"
    );
}

/// entity_graph 注册/注销（CreateTable/DropTable 联动）
#[test]
fn state_machine_apply_ddl_entity_graph_sync() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);
    let graph: Arc<dashmap::DashMap<String, crate::entity::EntityDef>> =
        Arc::new(dashmap::DashMap::new());
    sm.set_entity_graph(graph.clone());

    let entity = crate::entity::EntityDef {
        table_name: "graph_t".into(),
        ..Default::default()
    };
    let data = serde_json::to_vec(&entity).unwrap();
    sm.apply(&acl_entry(WalOpType::CreateTable, "graph_t", data))
        .unwrap();
    assert!(graph.contains_key("graph_t"), "CreateTable apply 后 graph 应注册");

    sm.apply(&acl_entry(WalOpType::DropTable, "graph_t", vec![]))
        .unwrap();
    assert!(
        !graph.contains_key("graph_t"),
        "DropTable apply 后 graph 应注销"
    );
}

/// apply_hook_registry 注入：before_node/after_node 挂载点触发
#[test]
fn state_machine_apply_with_hook_registry() {
    use crate::hooks::HookRegistry;
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);
    sm.set_apply_hook_registry(Arc::new(HookRegistry::new()));

    let entry = RaftLogEntry::new(
        1,
        1,
        WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            "t".into(),
            1,
            vec![],
        ),
    );
    sm.apply(&entry).unwrap();
}

/// ParallelApplier trait 方法透传（restore_snapshot / recover_from_wal）
#[test]
fn parallel_applier_trait_passthrough() {
    use super::RaftStateMachine;
    let applier = make_parallel_applier();

    // create_snapshot / last_applied 经 trait 直调
    let snap = applier.create_snapshot().unwrap();
    applier.restore_snapshot(&snap).unwrap();
    assert_eq!(applier.last_applied().index, snap.last_included_index);

    // recover_from_wal 透传 inner
    let entries = vec![WalEntry::new(
        WalLsn(1),
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "t".into(),
        1,
        vec![],
    )];
    let n = applier.recover_from_wal(&entries);
    assert_eq!(n, 0, "inner MockStorage 状态机 recover 语义：无 WAL 可恢复");
}

/// set_invalidate_hook：DML apply 后缓存失效回调触发
#[test]
fn state_machine_dml_invalidates_cache_via_hook() {
    let storage: Arc<dyn StorageBackend> = Arc::new(MockStorage);
    let sm = PksDbStateMachine::new(storage);
    let invalidated = std::sync::Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let sink = invalidated.clone();
    sm.set_invalidate_hook(move |table: &str| {
        sink.lock().push(table.to_string());
    });

    sm.apply(&acl_entry(WalOpType::Insert, "cache_t", vec![])).unwrap();
    sm.apply(&acl_entry(WalOpType::Delete, "cache_t", vec![])).unwrap();
    assert_eq!(
        *invalidated.lock(),
        vec!["cache_t".to_string(), "cache_t".to_string()],
        "Insert/Delete apply 都应触发失效回调"
    );
}
