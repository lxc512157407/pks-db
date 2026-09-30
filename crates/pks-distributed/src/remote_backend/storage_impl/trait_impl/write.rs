//! write 域方法体（自 trait_impl.rs 抽壳下沉，方法体 1:1）。

use super::*;

impl RemoteShardBackend {

    pub(crate) fn insert_binary__shell(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        // CR-2026-09-08-P23：内部表（`__` 前缀：审计/CDC 等系统表）是每节点
        // 本地表，写路径不参与分片路由——与读路径豁免（P13/P13b）对称。
        // 此前无豁免：审计钩子写 __audit_log 也走 shard 路由转发到目标
        // leader → 对端再触发自身审计写 → 再转发……嵌套转发风暴直至
        // 超时（N3 处理跨分片 insert 时主表写入从未到达 leader_dml 的
        // 真实卡点，E2E 诊断：dispatch 到达但 leader_dml 缺席）。
        if crate::auth::is_internal_table(table) {
            return self.local.insert_binary(table, key, values);
        }
        // CR-2026-09-08-P20a：单次 resolve，行动以该结果为准——原实现判定与
        // 转发各 resolve 一次，两次之间动态表被心跳更新（如本机当选）会使
        // 转发目标落回本机，GrpcNodeClient 对自身 peer 查询报 unknown node。
        // 行动时重验 target==local → 走 leader_dml（竞态下正确性优先）。
        let target = self.resolve_target_node(table, key);
        let result = if target == self.config.local_id || self.is_target_leader(table, key) {
            // 本节点是目标 shard Leader：执行 DML（单节点直接写 / 多节点走 Raft 复制）
            self.leader_dml(crate::storage::wal::WalOpType::Insert, table, key, values)
        } else {
            // 非 Leader：转发到目标 shard Leader（P27：命名字段格式）
            let fields = self.schema_fields_of(table).unwrap_or_default();
            self.rpc.remote_insert(target, table, key, values, &fields)
        };
        result?;
        // Phase 1b: 写成功后失效本地缓存（compute node 可能刚写过期的 Row）
        self.invalidate_cache_entry(table, key);
        Ok(())
    }

    pub(crate) fn replace_binary__shell(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        // CR-2026-09-08-P20a：同 insert_binary（单次 resolve + 行动重验）
        let target = self.resolve_target_node(table, key);
        let result = if target == self.config.local_id || self.is_target_leader(table, key) {
            // Leader：单节点走本地 replace_row_impl；多节点走 Raft（Insert op，apply 覆盖）。
            // 多节点分支经 leader_dml（已含 before_gate 闸门）；单节点分支原先"无 Principal
            // 上下文不挂闸门"（P0：PUT 全量覆盖写零权限检查）——现统一补闸门：
            // HookCtx::request 从 task-local 取 principal，与 leader_dml 同一闸门语义。
            if self.config.replication.is_single_node() {
                if let Some(reg) = &self.hook_registry {
                    let mut hctx = crate::hooks::HookCtx::request(
                        crate::storage::wal::WalOpType::Insert,
                        table,
                        key,
                    );
                    hctx.values = Some(values.to_vec());
                    if let Some(r) = reg.run_before_gate(&hctx) {
                        return r;
                    }
                }
                self.local.replace_binary(table, key, values)
            } else {
                self.leader_dml(crate::storage::wal::WalOpType::Insert, table, key, values)
            }
        } else {
            // 非 Leader：转发（语义上 PUT 全量写，复用 insert 通道；P27 命名字段）
            let fields = self.schema_fields_of(table).unwrap_or_default();
            self.rpc.remote_insert(target, table, key, values, &fields)
        };
        result?;
        self.invalidate_cache_entry(table, key);
        Ok(())
    }

    pub(crate) fn insert_many_with_txn__shell(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }

        // 归属盖章（默认行级安全写侧兜底）：executor 层已盖章的行自带正确归属
        // （stamp 幂等——普通用户的显式值会被覆盖为自己的，重盖无害）；绕过
        // executor 的调用方（内部 API / 集群转发）在此兜底获得归属。表无归属
        // 列 / 内部表跳过。无 principal + 过滤模式 → fail-closed（闸门语义一致）。
        //
        // CR-2026-09-08-P9 修复：原实现盖章后 `return self.insert_many_with_txn(...)`
        // 递归自身且无状态变化——表有归属列 + 已认证身份的批量写必然无限递归
        // 栈溢出（SQL 批量 Insert / 集群批量转发 100% 触发）。改为盖章后原地
        // 替换行集，一次性进入实现函数。
        let table_has_owner = self.local.table_has_field(table, crate::auth::OWNER_FIELD);
        let effective_rows: Vec<(i64, std::collections::HashMap<String, serde_json::Value>)> =
            if table_has_owner && !crate::auth::is_internal_table(table) {
                match crate::auth::current_principal() {
                    Some(p) if !p.is_super_admin() => rows
                        .iter()
                        .map(|(k, v)| {
                            let mut row = v.clone();
                            crate::auth::stamp_insert_row(&mut row, &p)?;
                            Ok((*k, row))
                        })
                        .collect::<PksResult<_>>()?,
                    Some(p) => {
                        // 超管：行可能带代写归属，只补缺失章（不覆盖显式值）。
                        rows
                            .iter()
                            .map(|(k, v)| {
                                let mut row = v.clone();
                                if !row.contains_key(crate::auth::OWNER_FIELD) {
                                    crate::auth::stamp_insert_row(&mut row, &p)?;
                                }
                                Ok((*k, row))
                            })
                            .collect::<PksResult<_>>()?
                    }
                    None => {
                        if crate::auth::rls_mode() != crate::auth::RlsMode::Off {
                            return Err(PksError::PermissionDenied(pks_common::i18n::msg(
                                "table '{0}': write requires an authenticated principal ({1})",
                                &[table, crate::auth::DENY_OR_MISSING],
                            )));
                        }
                        rows.to_vec()
                    }
                }
            } else {
                rows.to_vec()
            };
        self.insert_many_with_txn_impl(table, &effective_rows, txn_id)
    }

    pub(crate) fn update_binary__shell(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        // CR-2026-09-08-P23：内部表写豁免（同 insert_binary）
        if crate::auth::is_internal_table(table) {
            return self.local.update_binary(table, key, updates);
        }
        // CR-2026-09-08-P20a：同 insert_binary（单次 resolve + 行动重验）
        let target = self.resolve_target_node(table, key);
        let result = if target == self.config.local_id || self.is_target_leader(table, key) {
            self.leader_dml(crate::storage::wal::WalOpType::Update, table, key, updates)
        } else {
            let fields = self.schema_fields_of(table).unwrap_or_default();
            self.rpc.remote_update(target, table, key, updates, &fields)
        };
        result?;
        self.invalidate_cache_entry(table, key);
        Ok(())
    }

    pub(crate) fn update__shell(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        // 修复（PK TOCTOU 分布式旁路）：原实现 `self.local.update(...)` 直接写
        // 本地，绕过 Leader 路由——若改 PK 字段，两节点并发可静默丢失更新、且不走
        // Leader 的表写锁。改为与 update_binary 一致：路由到 shard Leader。
        //
        // P2x 修复（字段错位损坏）：原实现 `values.into_values()` 按 HashMap 随机
        // 序把命名 map 转位置参数，而 apply 侧 compact_values_to_map 按 schema
        // 位置对齐字段名——部分更新必然错位、多字段更新大概率错位。改走
        // expand_named_to_schema_width：按 entity 字段序全宽展开、未提及字段取
        // 原行现值，位置与 apply 侧对齐契约严格一致。
        let compact = self.expand_named_to_schema_width(table, key, &values)?;
        if compact.is_empty() {
            return Ok(()); // 行不存在：no-op（与 PaxBackend::update_row 语义一致）
        }
        // CR-2026-09-08-P20a：同 insert_binary（单次 resolve + 行动重验）
        let target = self.resolve_target_node(table, key);
        let result = if target == self.config.local_id || self.is_target_leader(table, key) {
            self.leader_dml(crate::storage::wal::WalOpType::Update, table, key, &compact)
        } else {
            let fields = self.schema_fields_of(table).unwrap_or_default();
            self.rpc.remote_update(target, table, key, &compact, &fields)
        };
        result?;
        self.invalidate_cache_entry(table, key);
        Ok(())
    }

    pub(crate) fn update_atomic__shell(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        // P2x 修复（双 bug）：
        // ① 原 Leader 分支 `local.update_atomic` 直写本地，完全绕过 Raft 复制——
        //    $inc 类写只存在于 Leader 本地，Follower 永久缺失，故障切换即丢写
        //    （副本静默分叉，且不触发任何错误）；
        // ② 原非 Leader 分支把算子对象按 HashMap 随机序位置化转发——字段错位且
        //    算子语义丢失（覆盖而非递增）。
        // 统一改走 expand_named_to_schema_width：算子对象经 from_json_value 保留
        // 为 CompactValue::Json，apply 侧 update_row 检出算子对象后按原子语义对
        // 各副本本地现值求值——原子语义与复制一致性同时成立。
        let compact = self.expand_named_to_schema_width(table, key, atomic_data)?;
        if compact.is_empty() {
            return Ok(());
        }
        // CR-2026-09-08-P20a：同 insert_binary（单次 resolve + 行动重验）
        let target = self.resolve_target_node(table, key);
        let result = if target == self.config.local_id || self.is_target_leader(table, key) {
            self.leader_dml(crate::storage::wal::WalOpType::Update, table, key, &compact)
        } else {
            let fields = self.schema_fields_of(table).unwrap_or_default();
            self.rpc.remote_update(target, table, key, &compact, &fields)
        };
        result?;
        self.invalidate_cache_entry(table, key);
        Ok(())
    }

    pub(crate) fn delete_binary__shell(&self, table: &str, key: i64) -> PksResult<()> {
        // CR-2026-09-08-P23：内部表写豁免（同 insert_binary）
        if crate::auth::is_internal_table(table) {
            return self.local.delete_binary(table, key);
        }
        // CR-2026-09-08-P20a：同 insert_binary（单次 resolve + 行动重验）
        let target = self.resolve_target_node(table, key);
        let result = if target == self.config.local_id || self.is_target_leader(table, key) {
            self.leader_dml(crate::storage::wal::WalOpType::Delete, table, key, &[])
        } else {
            self.rpc.remote_delete(target, table, key)
        };
        result?;
        self.invalidate_cache_entry(table, key);
        Ok(())
    }
}
