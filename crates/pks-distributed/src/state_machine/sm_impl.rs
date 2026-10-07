use super::*;
impl PksDbStateMachine {
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        Self {
            storage,
            applied_term: AtomicU64::new(0),
            applied_index: AtomicU64::new(0),
            applied_indices: parking_lot::Mutex::new(std::collections::HashSet::new()),
            invalidate_hook: parking_lot::Mutex::new(None),
            shard_config_hook: parking_lot::Mutex::new(None),
            table_generations: parking_lot::Mutex::new(None),
            // 🟠-2: 快照冻结锁初始化为未锁定
            snapshot_freeze: parking_lot::Mutex::new(()),
            apply_hook_registry: parking_lot::Mutex::new(None),
            acl_change_hook: parking_lot::Mutex::new(None),
            entity_graph: parking_lot::Mutex::new(None),
        }
    }

    /// 注入缓存失效回调（Leader + Follower 都经 apply_wal_entry 触发，保证跨节点失效）。
    pub fn set_invalidate_hook<F>(&self, hook: F)
    where
        F: Fn(&str) + Send + Sync + 'static,
    {
        *self.invalidate_hook.lock() = Some(Box::new(hook));
    }

    /// 注入分片配置变更回调（apply ShardConfigChange 时触发，runtime 切路由 + rebuild）。
    pub fn set_shard_config_hook<F>(&self, hook: F)
    where
        F: Fn(&crate::shard_router::ShardConfig, &crate::shard_router::ShardMap)
            + Send
            + Sync
            + 'static,
    {
        *self.shard_config_hook.lock() = Some(Box::new(hook));
    }

    /// 注入共享表版本号 map（Bug 2：snapshot 恢复后清空+重初始化所需）。
    pub fn set_table_generations(&self, gens: Arc<dashmap::DashMap<String, Arc<AtomicU64>>>) {
        *self.table_generations.lock() = Some(gens);
    }

    /// 统一钩子体系：注入 `HookRegistry`（节点前/后挂载点，Leader+Follower 都触发）。
    /// 不设置则跳过。
    pub fn set_apply_hook_registry(&self, reg: Arc<crate::hooks::HookRegistry>) {
        *self.apply_hook_registry.lock() = Some(reg);
    }

    /// P3-4：注入共享 RoleRegistry 引用（ACL 变更经 Raft apply 后即时生效）。
    ///
    /// 在 `PksDbBuilder::build()` 中与 `RbacAuthorizer` 共享同一 `Arc<RoleRegistry>` 实例。
    pub fn set_role_registry(&self, registry: Arc<crate::auth::rbac::RoleRegistry>) {
        *self.acl_change_hook.lock() = Some(registry);
    }

    /// CR-2026-09-08-P15：注入 PksDb 实例级 entity_graph（engine 装配调用）。
    /// DDL 复制 apply 时注册 schema，使 Follower 的 executor 能发现复制来的表。
    pub fn set_entity_graph(
        &self,
        graph: Arc<dashmap::DashMap<String, crate::entity::EntityDef>>,
    ) {
        *self.entity_graph.lock() = Some(graph);
    }

    /// 恢复 last_applied（从持久化文件加载）
    pub fn restore_applied(&self, pos: AppliedPosition) {
        self.applied_term.store(pos.term, Ordering::SeqCst);
        self.applied_index.store(pos.index, Ordering::SeqCst);
        // 快照恢复后，旧 applied_indices 全部作废（快照已含全部状态）
        self.applied_indices.lock().clear();
    }

    /// 从本地 WAL 日志重放恢复状态
    ///
    /// Follower 重启后调用。遍历 WAL 条目，逐条 apply 到存储引擎，
    /// 最终设置 `last_applied` 为最大 LSN。
    ///
    /// **注意**：此方法假设 WAL 条目已按 LSN 排序。
    /// 在 ARIES 恢复之后调用（Redo/Undo 已完成）。
    pub fn recover_from_wal_entries(&self, entries: &[WalEntry]) -> usize {
        let mut applied_count = 0;
        let mut max_lsn = 0u64;

        for entry in entries {
            // 跳过 Checkpoint 信号
            if matches!(entry.op_type, crate::storage::wal::WalOpType::Checkpoint)
                && entry.data.is_empty()
            {
                continue;
            }

            // 重放到存储引擎
            let raft_entry = RaftLogEntry {
                term: 0, // 重启时 term 未知，从 Leader 的 AppendEntries 学习
                index: entry.lsn.0,
                // 本地 WAL 重放：shard 归属不可知（WAL 按 shard 分文件，调用方
                // 逐 shard 重放时每条只属于自己的 shard），去重键以 0 填充不会
                // 与运行期 Raft apply 的键冲突（恢复前 applied_indices 已清空）。
                shard_id: 0,
                wal_entry: entry.clone(),
                membership: None,
            };

            if self.apply(&raft_entry).is_ok() {
                applied_count += 1;
                if entry.lsn.0 > max_lsn {
                    max_lsn = entry.lsn.0;
                }
            }
        }

        // 恢复 last_applied
        if max_lsn > 0 {
            self.restore_applied(AppliedPosition {
                term: 0,
                index: max_lsn,
            });
        }

        tracing::info!(applied_count, max_lsn, "wal replay recovery completed");

        applied_count
    }

    /// 将 WalEntry 应用到存储引擎
    ///
    /// 根据 `WalOpType` 分发到对应的 `StorageBackend` 方法。
    pub(crate) fn apply_wal_entry(&self, entry: &WalEntry) -> PksResult<()> {
        // 【统一钩子体系】节点前（before_node，Leader+Follower 都触发，不可短路，只读）。
        if let Some(reg) = self.apply_hook_registry.lock().as_ref() {
            let hctx = crate::hooks::HookCtx::from_entry(entry);
            reg.run_before_node(&hctx);
        }

        let mut is_dml = false;
        match entry.op_type {
            WalOpType::Insert | WalOpType::Update | WalOpType::Delete => {
                is_dml = true;
                self.apply_dml_entry(entry)?;
            }
            WalOpType::Commit => {
                self.storage.commit(&entry.txn_id.to_string())?;
            }
            WalOpType::Abort => {
                self.storage.rollback(&entry.txn_id.to_string())?;
            }
            WalOpType::Begin => {
                self.storage.begin(&entry.txn_id.to_string())?;
            }
            WalOpType::Checkpoint | WalOpType::CLR => {
                // Checkpoint/CLR 由 WAL 恢复引擎处理，状态机 Apply 时跳过
            }
            WalOpType::CreateTable => {
                // 🟠-2 修复：DDL 也需阻塞，防止 create_snapshot 的 list_tables→scan_raw
                // 窗口期发生表结构变更导致跨表快照不一致。
                let _freeze_guard = self.snapshot_freeze.lock();
                let entity: crate::entity::EntityDef = serde_json::from_slice(&entry.data)
                    .map_err(|e| {
                        crate::error::PksError::Internal(pks_common::i18n::msg(
                            "CreateTable: failed to deserialize EntityDef: {0}",
                            &[&e.to_string()],
                        ))
                    })?;
                self.storage.create_table(&entity)?;
                // CR-2026-09-08-P15：同步注册 entity_graph（engine 装配了才生效）。
                // 幂等 insert：Follower 重放旧 DDL 不破坏现有注册。
                if let Some(graph) = self.entity_graph.lock().clone() {
                    graph.insert(entity.table_name.clone(), entity);
                }
            }
            WalOpType::DropTable => {
                // 不可变表保护（第三层防御）：分布式 WAL 回放也跳过不可变系统表，
                // 防止某节点 DropTable 日志把审计表删掉。保护一致性的核心约束。
                self.apply_drop_table(entry)?;
            }
            WalOpType::ColdBlockEviction => {
                // Cold tier eviction is handled by TieredStore + BlockPersistence;
                // the state machine does not need to replay it.
            }
            WalOpType::ShardConfigChange => {
                self.apply_shard_config_change(entry);
            }
            WalOpType::CreateRole => {
                self.apply_create_role(entry)?;
            }
            WalOpType::DropRole => {
                self.apply_drop_role(entry)?;
            }
            WalOpType::GrantPermission => {
                self.apply_grant_permission(entry)?;
            }
            WalOpType::RevokePermission => {
                self.apply_revoke_permission(entry)?;
            }
        }
        // 缓存中毒修复（Phase 2 分布式）：DML apply 后失效本地缓存 + 推进 generation。
        // Leader 本地 apply 与 Follower 复制 apply 都经此路径，跨节点失效天然成立。
        if is_dml && let Some(hook) = self.invalidate_hook.lock().as_ref() {
            hook(&entry.table);
        }

        // plan31 2.1：用户/凭证/角色系统表落地 → bump UserRegistry epoch。
        // 各节点（Leader 本地 apply 与 Follower 复制 apply 都经此路径）下次认证
        // 请求时懒重载，实现"改角色/禁用/吊销全集群即时生效"。ACL entry
        // （CreateRole/DropRole/Grant/Revoke，op 12-15）改的是内存角色表且 table
        // 字段不指向三系统表——单独判断，一并 bump 保持内存态与表持久态同步收敛。
        {
            let is_auth_table_dml = is_dml && {
                let t = entry.table.as_str();
                t == crate::auth::user_registry::SYS_USERS
                    || t == crate::auth::user_registry::SYS_CREDENTIALS
                    || t == crate::auth::user_registry::SYS_ROLES
            };
            let is_acl_op = matches!(
                entry.op_type,
                WalOpType::CreateRole
                    | WalOpType::DropRole
                    | WalOpType::GrantPermission
                    | WalOpType::RevokePermission
            );
            if is_auth_table_dml || is_acl_op {
                crate::auth::user_registry::bump_epoch();
            }
        }

        let result = Ok(());

        // 【统一钩子体系】节点后（after_node，Leader+Follower 都触发）。
        // 缓存失效/分片变更/ACL 变更/审计最终结果挂这（按 op_type 区分子事件）。
        if let Some(reg) = self.apply_hook_registry.lock().as_ref() {
            let hctx = crate::hooks::HookCtx::from_entry(entry);
            reg.run_after_node(&hctx, &result);
        }

        result
    }

    /// Apply Insert/Update/Delete（DML）。持 snapshot_freeze 锁，保证 create_snapshot
    /// 逐表 scan_raw 读到全量一致视图（🟠-2）。
    pub(crate) fn apply_dml_entry(&self, entry: &WalEntry) -> PksResult<()> {
        let _freeze_guard = self.snapshot_freeze.lock();
        match entry.op_type {
            WalOpType::Insert => {
                let values = decode_compact_values(&entry.data);
                self.storage
                    .insert_binary(&entry.table, entry.key, &values)?;
            }
            WalOpType::Update => {
                let values = decode_compact_values(&entry.data);
                self.storage
                    .update_binary(&entry.table, entry.key, &values)?;
            }
            WalOpType::Delete => {
                self.storage.delete_binary(&entry.table, entry.key)?;
            }
            _ => unreachable!("apply_dml_entry 仅处理 Insert/Update/Delete"),
        }
        Ok(())
    }

    /// Apply DropTable：不可变系统表保护（第三层防御）——分布式回放跳过不可变系统表，
    /// 防止某节点 DropTable 日志把审计表删掉。
    pub(crate) fn apply_drop_table(&self, entry: &WalEntry) -> PksResult<()> {
        if crate::protocol::system_tables::is_immutable_table(&entry.table) {
            tracing::warn!(
                table = %entry.table,
                "distributed replay skipping drop_table: target is an immutable system table"
            );
            return Ok(());
        }
        let _freeze_guard = self.snapshot_freeze.lock();
        self.storage.drop_table(&entry.table)?;
        // CR-2026-09-08-P15：同步注销 entity_graph（与 CreateTable 注册对称）
        if let Some(graph) = self.entity_graph.lock().clone() {
            graph.remove(&entry.table);
        }
        Ok(())
    }

    /// Apply ShardConfigChange：反序列化 (ShardConfig, ShardMap) → 回调 runtime 切路由。
    /// data = serde_json 序列化的 (ShardConfig, ShardMap) 元组。
    pub(crate) fn apply_shard_config_change(&self, entry: &WalEntry) {
        let Ok((config, map)): serde_json::Result<(
            crate::shard_router::ShardConfig,
            crate::shard_router::ShardMap,
        )> = serde_json::from_slice(&entry.data) else {
            tracing::warn!("shardconfigchange deserialization failed; skipping");
            return;
        };
        if let Some(hook) = self.shard_config_hook.lock().as_ref() {
            hook(&config, &map);
        } else {
            tracing::warn!(
                "shardconfigchange applied without shard_config_hook; routing not switched (single node?)"
            );
        }
    }

    /// Apply CreateRole：反序列化 Role → registry.create_role。
    pub(crate) fn apply_create_role(&self, entry: &WalEntry) -> PksResult<()> {
        let Some(registry) = self.acl_change_hook.lock().clone() else {
            tracing::debug!("create_role applied without acl_change_hook; skipping");
            return Ok(());
        };
        let role: crate::auth::rbac::Role = serde_json::from_slice(&entry.data).map_err(|e| {
            crate::error::PksError::Internal(format!("CreateRole deserialization failed: {e}"))
        })?;
        registry.create_role(role)?;
        Ok(())
    }

    /// Apply DropRole：解码 role_name → registry.drop_role。
    pub(crate) fn apply_drop_role(&self, entry: &WalEntry) -> PksResult<()> {
        let Some(registry) = self.acl_change_hook.lock().clone() else {
            tracing::debug!("drop_role applied without acl_change_hook; skipping");
            return Ok(());
        };
        let role_name = String::from_utf8(entry.data.clone())
            .map_err(|e| crate::error::PksError::Internal(format!("DropRole decoding failed: {e}")))?;
        registry.drop_role(&role_name)?;
        Ok(())
    }

    /// Apply GrantPermission：反序列化 (role_name, permission) → registry.grant_permission。
    pub(crate) fn apply_grant_permission(&self, entry: &WalEntry) -> PksResult<()> {
        let Some(registry) = self.acl_change_hook.lock().clone() else {
            tracing::debug!("grant_permission applied without acl_change_hook; skipping");
            return Ok(());
        };
        let (role_name, permission): (String, crate::auth::rbac::Permission) =
            serde_json::from_slice(&entry.data).map_err(|e| {
                crate::error::PksError::Internal(format!("GrantPermission deserialization failed: {e}"))
            })?;
        registry.grant_permission(&role_name, permission.privilege, permission.resource)?;
        Ok(())
    }

    /// Apply RevokePermission：反序列化 (role_name, privilege, resource) → registry.revoke_permission。
    pub(crate) fn apply_revoke_permission(&self, entry: &WalEntry) -> PksResult<()> {
        let Some(registry) = self.acl_change_hook.lock().clone() else {
            tracing::debug!("revoke_permission applied without acl_change_hook; skipping");
            return Ok(());
        };
        let (role_name, privilege, resource): (
            String,
            crate::auth::rbac::Privilege,
            crate::auth::rbac::Resource,
        ) = serde_json::from_slice(&entry.data).map_err(|e| {
            crate::error::PksError::Internal(format!("RevokePermission deserialization failed: {e}"))
        })?;
        registry.revoke_permission(&role_name, privilege, &resource)?;
        Ok(())
    }
}

