use super::*;
impl RemoteShardBackend {
    /// P2x：命名 map → schema 全宽位置序 CompactValues（update/update_atomic 共用）。
    ///
    /// 背景：apply 侧（compact_values_to_map）把位置参数按 entity 字段序对齐字段
    /// 名——位置序必须与 schema 严格一致，且未提及字段必须以原行现值补全（Null
    /// 会被当作真值写入）。此前调用方用 `HashMap::into_values()` 随机序直接位置
    /// 化：部分更新必然错位、多字段更新大概率错位（SET age=30 写进 schema 首字段）。
    ///
    /// 更新值允许是原子算子对象（{"$inc":1}）：`from_json_value` 保留为
    /// CompactValue::Json，apply 的 update_row 检出算子对象后按原子语义对现值
    /// 求值——$inc 语义经 Raft 复制在各副本一致成立。
    ///
    /// 返回空 Vec = 目标行不存在（无可更新目标，与 PaxBackend::update_row 的
    /// no-op 语义一致），调用方短路返回 Ok。
    pub(crate) fn expand_named_to_schema_width(
        &self,
        table: &str,
        key: i64,
        updates: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<crate::storage::pks_backend::CompactValue>> {
        // 字段序来源：优先注入的 entity schema；未注入回退原行 field_names 序
        // （行本身即按该序存储，round-trip 自洽）。
        let schema_names: Option<Vec<String>> = {
            let guard = self.entity_graph.read();
            guard.as_ref().and_then(|g| {
                pks_common::entity::registry::get_entity(g.as_ref(), table).map(|e| {
                    e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>()
                })
            })
        };
        let row = match self.get(table, key)? {
            Some(r) => r,
            None => return Ok(Vec::new()),
        };
        let order: Vec<String> = match schema_names {
            Some(names) => names,
            None => row.field_names.as_ref().clone(),
        };
        if order.is_empty() {
            return Err(PksError::TableNotFound(table.to_string()));
        }
        // 原行现值打底：保留原始 CompactValue（Decimal128 等不经 JSON round-trip，
        // 防止 scale/类型污染），仅更新字段走 from_json_value 转换。
        let mut merged: HashMap<String, crate::storage::pks_backend::CompactValue> =
            HashMap::with_capacity(order.len());
        for (i, fname) in row.field_names.iter().enumerate() {
            if let Some(cv) = row.values.get(i) {
                merged.insert(fname.clone(), cv.clone());
            }
        }
        for (k, v) in updates {
            merged.insert(
                k.clone(),
                crate::storage::pks_backend::CompactValue::from_json_value(v.clone()),
            );
        }
        Ok(order
            .iter()
            .map(|f| {
                merged
                    .get(f)
                    .cloned()
                    .unwrap_or(crate::storage::pks_backend::CompactValue::Null)
            })
            .collect())
    }

        /// insert_many_with_txn 的实现体（归属盖章完成后进入；见 P9 注释）。
        pub(crate) fn insert_many_with_txn_impl(
            &self,
            table: &str,
            rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
            txn_id: Option<&str>,
        ) -> PksResult<()> {
            if rows.is_empty() {
                return Ok(());
            }
    
            // 【统一钩子体系】③ 批量闸门前置——**所有分支统一过门**（P0 修复）。
            // 单节点/分片/Leader 三分支曾只有 Leader 分支过门；单节点是嵌入式默认形态，
            // 绕门 = 默认部署批量写零权限检查。整批一次调用（O(批)），未注册 registry 零开销跳过。
            if let Some(reg) = &self.hook_registry {
                use crate::storage::pks_backend::utils::values_to_compact;
                // P28：schema 序（apply 侧按 schema 位置对齐；None 退回行键序）
                let schema_order = self.schema_fields_of(table);
                let gate_entries: Vec<crate::storage::wal::WalEntry> = rows
                    .iter()
                    .map(|(key, values)| {
                        // CR-2026-09-08-P28：字段序必须用 entity schema 序——
                        // apply 侧 compact_values_to_map 按 schema 位置对齐，
                        // HashMap.keys() 随机序会使值列错位（每次运行随机互换）。
                        let field_names = schema_order
                            .clone()
                            .unwrap_or_else(|| values.keys().cloned().collect());
                        let compact = values_to_compact(values, &field_names);
                        crate::storage::wal::WalEntry::new(
                            WalLsn(0),
                            TxnId(0),
                            WalLsn(0),
                            crate::storage::wal::WalOpType::Insert,
                            table.to_string(),
                            *key,
                            self.serialize_values(&compact),
                        )
                    })
                    .collect();
                if let Some(r) = reg.run_before_gate_many(&gate_entries) {
                    return r; // ShortCircuit：拒绝整批
                }
            }
    
            // 单节点模式：直接委托本地批量写入（已有批量优化，绕过逐条 Raft）
            if self.config.replication.is_single_node() {
                return self.local.insert_many_with_txn(table, rows, txn_id);
            }
    
            // Phase 2 分片模式：逐条路由（批量优化需跨分片分组聚合，暂不实现）
            if self.shard_router.is_some() {
                use crate::storage::pks_backend::utils::values_to_compact;
                // P28：schema 序展开（见上方注释；None 时退回行自身键序）
                let schema_order = self.schema_fields_of(table);
                for (key, values) in rows {
                    let field_names =
                        schema_order.clone().unwrap_or_else(|| values.keys().cloned().collect());
                    let compact = values_to_compact(values, &field_names);
                    self.insert_binary(table, *key, &compact)?;
                }
                return Ok(());
            }
    
            if self.is_local_leader() {
                // 多节点 Leader：批量构造 WalEntry → 一次 Raft replicate_batch
                use crate::storage::pks_backend::utils::values_to_compact;
                // P28：schema 序展开（同上）
                let schema_order = self.schema_fields_of(table);
                let entries: Vec<crate::storage::wal::WalEntry> = rows
                    .iter()
                    .map(|(key, values)| {
                        // CR-2026-09-08-P28：字段序必须用 entity schema 序——
                        // apply 侧 compact_values_to_map 按 schema 位置对齐，
                        // HashMap.keys() 随机序会使值列错位（每次运行随机互换）。
                        let field_names = schema_order
                            .clone()
                            .unwrap_or_else(|| values.keys().cloned().collect());
                        let compact = values_to_compact(values, &field_names);
                        crate::storage::wal::WalEntry::new(
                            WalLsn(0),
                            TxnId(txn_id.and_then(|s| s.parse().ok()).unwrap_or(0)),
                            WalLsn(0),
                            crate::storage::wal::WalOpType::Insert,
                            table.to_string(),
                            *key,
                            self.serialize_values(&compact),
                        )
                    })
                    .collect();
                // 一次提交全部 WalEntry（state_machine 批量 apply 到本地 + 复制到 Followers）
                // 闸门已在方法入口统一过（见函数开头 run_before_gate_many），此处不再重复。
                let result = self
                    .hook
                    .on_batch_flushed(&entries, crate::distributed::types::AckLevel::Majority);
                result?;
                // Phase 1b: 批量写入后失效所有受影响行的缓存
                for (key, _) in rows {
                    self.invalidate_cache_entry(table, *key);
                }
                return Ok(());
            }
    
            // Follower：逐条路由转发到目标 shard Leader（P22 修复：改用 resolve_target_node
            // 而非 route_target——前者按 shard 路由，后者是全局 leader）
            use crate::storage::pks_backend::utils::values_to_compact;
            for (key, values) in rows {
                let field_names: Vec<String> = values.keys().cloned().collect();
                let compact = values_to_compact(values, &field_names);
                let target = self.resolve_target_node(table, *key);
                self.rpc
                    .remote_insert(target, table, *key, &compact, &field_names)?;
                // Phase 1b: 逐条转发成功后失效本地缓存
                self.invalidate_cache_entry(table, *key);
            }
            Ok(())
        }
    }
