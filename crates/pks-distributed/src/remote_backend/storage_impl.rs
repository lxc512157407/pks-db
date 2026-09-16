use super::RemoteShardBackend;
use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};
use crate::storage::wal::{TxnId, WalLsn};
use std::collections::HashMap;
use std::sync::Arc;

impl StorageBackend for RemoteShardBackend {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn open(&self, path: &std::path::Path) -> PksResult<()> {
        // open 是本地操作，透传到本地 backend
        self.local.open(path)
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        // 🔴-17.3 修复：DDL 先走 Raft 共识，共识成功后才由 state_machine.apply
        // 在 Leader 本地建表——不再先 self.local.create_table 再复制。
        // 原顺序（本地先建表 → 再 Raft 复制）的问题是：复制失败 → Leader 有表、
        // Follower 无表 → 集群 schema 永久分叉。修正后：复制是前提，apply 在
        // Leader 和 Follower 上对等执行（Leader 在 replicate_batch→apply，Follower
        // 在 handle_append_entries→apply），天然一致。
        let entity_json = serde_json::to_vec(entity)
            .map_err(|e| PksError::Internal(format!("EntityDef serialization failed: {e}")))?;
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(
                // lsn 由 ReplicationCoordinator 分配
                0,
            ),
            WalLsn(0),
            crate::storage::wal::WalOpType::CreateTable,
            entity.table_name.clone(),
            0,
            entity_json,
        );
        // 【统一钩子体系】③ DDL 闸门（P0 修复）：建表原先不过任何权限检查——
        // 普通用户可建任意表。现经 before_gate 走表级授权（CreateTable 映射
        // DsqpOperation::ColumnarCreate，见 hooks::adapters::map_wal_op_to_dsqp）。
        // principal 从 task-local 取（HookCtx::request）；嵌入式无 auth 自然放行。
        if let Some(reg) = &self.hook_registry {
            let hctx = crate::hooks::HookCtx::request(
                crate::storage::wal::WalOpType::CreateTable,
                &entity.table_name,
                0,
            );
            if let Some(r) = reg.run_before_gate(&hctx) {
                return r;
            }
        }
        self.hook
            .on_batch_flushed(&[entry], crate::distributed::types::AckLevel::Majority)?;
        // CR-2026-09-08-P16：Raft 共识成功后，**发起端本地立即建 namespace**。
        // 真 leader（Multi-Raft 下按 shard 路由，可能是别的节点）apply 的是它
        // 自己的 storage/graph；发起端若不本地建，共识已成功但本节点
        // executor 仍 table not found（时序缺陷：apply 只发生在 leader）。
        // 幂等容错：本地已建（例如本机就是 leader 已 apply）返回 ValidationError，
        // 吞掉；其他错误（IO）传播。graph 注册由 P15 的 apply 端 + 本节点
        // executor.create_table 上游完成（PksDb::create_table 注册后调本方法）。
        if let Err(e) = self.local.create_table(entity) {
            match e {
                PksError::ValidationError(_) => {} // 已存在（leader 已 apply 到本机）
                other => return Err(other),
            }
        }
        Ok(())
    }

    fn drop_table(&self, table: &str) -> PksResult<()> {
        // 🔴-17.3 修复：同 create_table——先 Raft 共识，apply 阶段才本地删表。
        let entry = crate::storage::wal::WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            crate::storage::wal::WalOpType::DropTable,
            table.to_string(),
            0,
            vec![],
        );
        // 【统一钩子体系】③ DDL 闸门（P0 修复）：删表原先只挡不可变系统表
        // （state_machine apply 侧），Leader 入口无权限检查——普通用户可删
        // 任意业务表。现经 before_gate 走表级授权（DropTable → DsqpOperation::DropTable）。
        if let Some(reg) = &self.hook_registry {
            let hctx =
                crate::hooks::HookCtx::request(crate::storage::wal::WalOpType::DropTable, table, 0);
            if let Some(r) = reg.run_before_gate(&hctx) {
                return r;
            }
        }
        self.hook
            .on_batch_flushed(&[entry], crate::distributed::types::AckLevel::Majority)?;
                Ok(())
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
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

    /// 全量替换（PUT 语义）：覆盖已有行。
    ///
    /// 走与 insert 相同的 leader/转发路由。KV 存储中 replace 为幂等覆盖写，
    /// 复用 Insert op_type 经 Raft 复制（apply 时覆盖目标行）；单节点分支显式
    /// 调本地 `replace_binary` 以走 replace_row_impl（允许覆盖已存在主键）。
    fn replace_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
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

    /// 批量插入优化：将多行合并为一次 Raft replicate_batch，减少复制延迟
    fn insert_many_with_txn(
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
                            return Err(PksError::PermissionDenied(format!(
                                "表 '{}'：写入需要已认证主体（{}）",
                                table,
                                crate::auth::DENY_OR_MISSING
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

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        // Phase 1 不分片：所有节点有完整数据副本，get_raw 始终本地读。
        // Lease 过期时本地读可能读到过期数据，但 get_raw 用于原始二进制访问，
        // 不值得为此引入 remote_get_raw 接口。Phase 2 分片后改为分片感知路由。
        if !self.should_read_locally() {
            tracing::debug!("Follower get_raw 在 Lease 过期期间执行，可能读到过期数据");
        }
        self.local.get_raw(table, key)
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        // Phase 1b: 计算节点热行缓存（stateless_mode 下读穿透）
        if self.stateless_mode {
            if let Some(ref cache) = self.compute_cache
                && let Some(row) = cache.get(table, key)
            {
                return Ok(Some(row));
            }
            // Phase 1b: 本地缓存回退（miss 热行缓存后查本地 PaxBackend 缓存）
            if let Ok(Some(row)) = self.local.get(table, key) {
                // 回填热行缓存，后续请求直接命中
                if let Some(cache) = &self.compute_cache {
                    cache.insert(table, key, Arc::clone(&row));
                }
                return Ok(Some(row));
            }
        }
        // Phase 2 分片模式：先检查本节点是否持有目标 shard 数据。
        // CR-2026-09-08-P13b：内部表（`__` 前缀）是每节点本地表，不参与分片
        // 转发（与 scan 侧 P13 同语义；serve_http 的迁移调度器周期查
        // __migration_tasks，不豁免会形成跨节点转发风暴，挤爆限流）。
        // CR-2026-09-08-P20a：单次 resolve + 行动重验（同 insert_binary）——
        // 原判定与转发各 resolve 一次，两次之间认知更新会使转发目标漂移。
        if self.shard_router.is_some() && !crate::auth::is_internal_table(table) {
            let target = self.resolve_target_node(table, key);
            if target != self.config.local_id && !self.is_target_leader(table, key) {
                // 数据不在本节点：转发到目标 shard Leader
                let row = self.rpc.remote_get(target, table, key)?;
                // Phase 1b: RPC miss 后写缓存
                if self.stateless_mode
                    && let (Some(cache), Some(row)) = (&self.compute_cache, &row)
                {
                    cache.insert(table, key, Arc::clone(row));
                }
                return Ok(row);
            }
        }
        // 数据在本节点：Lease 读决策（P24：表级判定——本机是 shard leader /
        // 内部表 → 权威本地读；lease 过期的 follower 转发到该表 shard leader）
        if self.should_read_table_locally(table, key) {
            self.local.get(table, key)
        } else {
            // Follower + Lease 过期：转发到该表 shard Leader（P24：原 route_target
            // 是全局 leader，与表所在 shard 不一致时对端再 merge 转回 = 环）
            match self.read_redirect_target(table, key) {
                Some(target) => {
                    let row = self.rpc.remote_get(target, table, key)?;
                    // Phase 1b: RPC miss 后写缓存
                    if self.stateless_mode
                        && let (Some(cache), Some(row)) = (&self.compute_cache, &row)
                    {
                        cache.insert(table, key, Arc::clone(row));
                    }
                    Ok(row)
                }
                None => self.local.get(table, key), // 解析回本机（竞态兜底）：本地读
            }
        }
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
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

    fn update(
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

    fn update_atomic(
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

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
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

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        self.ensure_safe_read()?;
        self.local.scan_raw(table)
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        // P24：表级判定（本机 shard leader / 内部表 → 本地读 + 跨分片合并；
        // lease 过期 → 转发该表 shard leader，由 Leader 执行本地读 + 合并）
        if self.should_read_table_locally(table, 0) {
            // Leader / 单节点 / Lease 安全窗口内：本地读 + 跨分片合并
            let local_rows = self.local.scan(table)?;
            self.merge_remote_scan(table, local_rows, &HashMap::new())
        } else {
            // Bug 1 加固 + P24：Follower Lease 过期（ReadIndex/RedirectToLeader）→
            // 转发到该表 shard Leader（原 route_target 全局 leader 会与表 shard
            // 不一致，对端 merge 再转回 = ping-pong 环），由 Leader 执行本地读
            // + 跨分片合并，保证线性一致（不再静默返回过期数据）
            match self.read_redirect_target(table, 0) {
                Some(target) => self.rpc.remote_scan(target, table, &HashMap::new()),
                None => {
                    let local_rows = self.local.scan(table)?;
                    self.merge_remote_scan(table, local_rows, &HashMap::new())
                } // 解析回本机（竞态兜底）
            }
        }
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        // P24：表级判定（同 scan）
        let merged = if self.should_read_table_locally(table, 0) {
            // Leader / 单节点 / Lease 安全窗口内：本地投影读 + 跨分片合并
            let local_rows = self.local.scan_projected(table, fields)?;
            // 投影已在本地执行，远程分片返回全量行后再投影
            self.merge_remote_scan(table, local_rows, &HashMap::new())?
        } else {
            // Bug 1 加固 + P24：Follower Lease 过期 → 转发到该表 shard Leader
            // 取全量行，再本地投影（原 route_target 全局 leader 会形成环）
            match self.read_redirect_target(table, 0) {
                Some(target) => self.rpc.remote_scan(target, table, &HashMap::new())?,
                None => {
                    let local_rows = self.local.scan_projected(table, fields)?;
                    self.merge_remote_scan(table, local_rows, &HashMap::new())?
                } // 解析回本机（竞态兜底）
            }
        };
        // 对远程行的投影（复用 StorageBackend trait 方法，但这里需要手动投影）
        if fields.is_empty() {
            return Ok(merged);
        }
        let projected: Vec<Row> = merged
            .into_iter()
            .map(|row| {
                let mut new_fields = Vec::new();
                let mut new_values = smallvec::smallvec![];
                for (i, fname) in row.field_names.iter().enumerate() {
                    if fields.contains(fname) {
                        new_fields.push(fname.clone());
                        if i < row.values.len() {
                            new_values.push(row.values[i].clone());
                        } else {
                            new_values.push(CompactValue::Null);
                        }
                    }
                }
                Row {
                    key: row.key,
                    field_names: Arc::new(new_fields),
                    values: new_values,
                }
            })
            .collect();
        Ok(projected)
    }

    fn scan_filtered(
        &self,
        table: &str,
        filters: &HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<Row>> {
        // P24：表级判定（同 scan）
        if self.should_read_table_locally(table, 0) {
            // Leader / 单节点 / Lease 安全窗口内：本地过滤读 + 跨分片合并
            let local_rows = self.local.scan_filtered(table, filters)?;
            // 远程行已在远程节点执行过滤（GrpcNodeClient 转发带 filters 的 scan）
            // 本地行已过滤，合并结果无需再过滤
            self.merge_remote_scan(table, local_rows, filters)
        } else {
            // Bug 1 加固 + P24：Follower Lease 过期 → 转发到该表 shard Leader
            // （带 filters 下推；原 route_target 全局 leader 会形成环）
            match self.read_redirect_target(table, 0) {
                Some(target) => self.rpc.remote_scan(target, table, filters),
                None => {
                    let local_rows = self.local.scan_filtered(table, filters)?;
                    self.merge_remote_scan(table, local_rows, filters)
                } // 解析回本机（竞态兜底）
            }
        }
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        self.ensure_safe_read()?;
        let local_rows = self.local.scan_range(table, start, end)?;
        // 远程分片的范围扫描：scan_range 在各分片本地执行，合并结果
        // 注意：不同分片的数据范围不重叠（按 shard_key 哈希），所以合并是安全的
        self.merge_remote_scan(table, local_rows, &HashMap::new())
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        // Bug 1 加固 + P24：Follower Lease 过期 → 转发整个 count 到该表 shard
        // Leader（原 route_target 全局 leader 会形成环），由 Leader 完成本地
        // count + 跨分片求和，保证线性一致
        if !self.should_read_table_locally(table, 0) {
            if let Some(target) = self.read_redirect_target(table, 0) {
                let rows = self.rpc.remote_scan(target, table, &HashMap::new())?;
                return Ok(rows.len() as u64);
            }
            // 解析回本机（竞态兜底）：落到下方本地 count 路径
        }
        match &self.shard_router {
            None => self.local.count(table),
            Some(router) => {
                // 单节点模式：直接本地 count
                if self.config.replication.is_single_node() {
                    return self.local.count(table);
                }
                // 多分片：并行 count 各分片，求和
                let shards = router.shard_ids();
                let local_id = self.config.local_id;
                let rpc = Arc::clone(&self.rpc);

                let handles: Vec<_> = shards
                    .into_iter()
                    .filter_map(|shard| {
                        let leader = router.shard_leader(shard)?;
                        let table_s = table.to_string();
                        let rpc = Arc::clone(&rpc);
                        let local = Arc::clone(&self.local);
                        Some(std::thread::spawn(move || -> PksResult<u64> {
                            if leader == local_id {
                                local.count(&table_s)
                            } else {
                                // 远程 count：用 scan + len 近似（remote_count 方法未在 RPC trait 中定义）
                                let rows = rpc.remote_scan(leader, &table_s, &HashMap::new())?;
                                Ok(rows.len() as u64)
                            }
                        }))
                    })
                    .collect();

                let mut total: u64 = 0;
                for h in handles {
                    total += h.join().map_err(|_| {
                        PksError::Internal("cross-shard count thread panicked".into())
                    })??;
                }
                Ok(total)
            }
        }
    }

    fn flush(&self) -> PksResult<()> {
        self.local.flush()
    }

    fn begin(&self, txn_id: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
        self.local.begin(txn_id)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        self.local.commit(txn_id)
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        self.local.rollback(txn_id)
    }

    /// Phase 2: 跨分片 2PC 事务（拆分为 Prepare/DML/Commit 三步）
    ///
    /// - `prepare_two_phase`：并行向所有分片参与者发送 Prepare
    /// - DML 执行由调用方逐条完成（通过 `self.execute()` 自动路由到目标分片）
    /// - `commit_two_phase` / `rollback_two_phase`：向所有参与者发送最终决定
    fn prepare_two_phase(&self, txn_id: &str, ops: &[(String, i64)]) -> PksResult<()> {
        let coord = self.two_phase.as_ref().ok_or_else(|| {
            PksError::Internal("RemoteShardBackend: TwoPhaseCoordinator not configured".into())
        })?;

        if !coord.needs_two_phase(ops)? {
            return Ok(()); // 单分片，无需 2PC
        }

        // 构造 TxnOp（保留 op_type 和 values，不做截断）
        use crate::distributed::two_phase::{TxnOp, TxnOpType};
        let tx_ops: Vec<TxnOp> = ops
            .iter()
            .map(|(table, key)| TxnOp {
                table: table.clone(),
                key: *key,
                op_type: TxnOpType::Insert, // Prepare 阶段只记录参与分片，op_type 不影响投票
                values: Vec::new(),
            })
            .collect();

        // 执行 Prepare（并行向所有参与者发送），丢弃返回的分组信息（已缓存）
        coord.prepare(txn_id, &tx_ops)?;
        Ok(())
    }

    fn commit_two_phase(&self, txn_id: &str) -> PksResult<()> {
        let coord = self.two_phase.as_ref().ok_or_else(|| {
            PksError::Internal("RemoteShardBackend: TwoPhaseCoordinator not configured".into())
        })?;
        let r = coord.commit(txn_id);
        // CR-2026-09-06-#2 接线：终态已定的路径顺手清扫泄漏条目（上次验证
        // 发现 evict_stale 曾零调用方——死代码修复）。10 分钟以上未推进的
        // in_flight/ops_cache 条目只可能是泄漏（正常 2PC 毫秒级完成），
        // 清理不影响本事务（本 txn 已在上一步 remove）。retain 全量扫描
        // 仅在提交路径执行且 map 通常个位数条目，开销可忽略。
        coord.evict_stale(std::time::Duration::from_secs(600));
        r
    }

    fn rollback_two_phase(&self, txn_id: &str) -> PksResult<()> {
        let coord = self.two_phase.as_ref().ok_or_else(|| {
            PksError::Internal("RemoteShardBackend: TwoPhaseCoordinator not configured".into())
        })?;
        let r = coord.rollback(txn_id);
        // 同上：终态路径顺手清扫。
        coord.evict_stale(std::time::Duration::from_secs(600));
        r
    }

    fn needs_two_phase(&self, ops: &[(String, i64)]) -> PksResult<bool> {
        match self.two_phase.as_ref() {
            Some(coord) => coord.needs_two_phase(ops),
            None => Ok(false),
        }
    }

    fn inject_entity_graph(&self, graph: Arc<dashmap::DashMap<String, EntityDef>>) {
        // 注入 schema：本地注入 + 走 Raft 日志（DDL 同理）
        self.local.inject_entity_graph(Arc::clone(&graph));
        // P2x：留存副本——update/update_atomic 展开 schema 全宽位置序取字段序用
        *self.entity_graph.write() = Some(graph);
    }

    fn table_has_field(&self, table: &str, field: &str) -> bool {
        self.local.table_has_field(table, field)
    }

    fn list_tables(&self) -> PksResult<Vec<String>> {
        self.local.list_tables()
    }
}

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
    fn expand_named_to_schema_width(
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
        fn insert_many_with_txn_impl(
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


#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::remote_backend::RemoteShardBackend;
    use crate::storage::pks_backend::{CompactValue, StorageBackend};
    use std::collections::HashMap;
    use std::sync::Arc;

    /// MockStorage（与 remote_backend/tests.rs 同款最小实现，独立避免跨测试模块耦合）
    struct MemStorage;

    impl StorageBackend for MemStorage {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn open(&self, _: &std::path::Path) -> PksResult<()> {
            Ok(())
        }
        fn create_table(&self, _: &crate::entity::EntityDef) -> PksResult<()> {
            Ok(())
        }
        fn drop_table(&self, _: &str) -> PksResult<()> {
            Ok(())
        }
        fn insert_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> PksResult<()> {
            Ok(())
        }
        fn get_raw(&self, _: &str, _: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
            Ok(None)
        }
        fn get(&self, _: &str, _: i64) -> PksResult<Option<Arc<crate::storage::pks_backend::Row>>> {
            Ok(None)
        }
        fn update_binary(&self, _: &str, _: i64, _: &[CompactValue]) -> PksResult<()> {
            Ok(())
        }
        fn update(
            &self,
            _: &str,
            _: i64,
            _: HashMap<String, serde_json::Value>,
        ) -> PksResult<()> {
            Ok(())
        }
        fn update_atomic(
            &self,
            _: &str,
            _: i64,
            _: &HashMap<String, serde_json::Value>,
        ) -> PksResult<()> {
            Ok(())
        }
        fn delete_binary(&self, _: &str, _: i64) -> PksResult<()> {
            Ok(())
        }
        fn scan_raw(&self, _: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
            Ok(Vec::new())
        }
        fn scan(&self, _: &str) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_projected(
            &self,
            _: &str,
            _: &[String],
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_filtered(
            &self,
            _: &str,
            _: &HashMap<String, serde_json::Value>,
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn scan_range(
            &self,
            _: &str,
            _: i64,
            _: i64,
        ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(Vec::new())
        }
        fn count(&self, _: &str) -> PksResult<u64> {
            Ok(0)
        }
        fn flush(&self) -> PksResult<()> {
            Ok(())
        }
        fn begin(&self, _: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
            Ok(crate::storage::pks_backend::Transaction {
                txn_id: String::new(),
                status: crate::storage::pks_backend::TransactionStatus::Active,
                snapshot: HashMap::new(),
                begin_ts: 0,
                commit_ts: None,
            })
        }
        fn commit(&self, _: &str) -> PksResult<()> {
            Ok(())
        }
        fn rollback(&self, _: &str) -> PksResult<()> {
            Ok(())
        }
    }

    /// expand_named_to_schema_width：行不存在 → 空 Vec（no-op 短路契约）
    #[test]
    fn expand_named_ghost_row_returns_empty() {
        let backend = RemoteShardBackend::single_node(Arc::new(MemStorage));
        let updates = HashMap::from([("v".to_string(), serde_json::json!(1))]);
        let out = backend
            .expand_named_to_schema_width("t", 999, &updates)
            .expect("行不存在走 no-op 短路");
        assert!(out.is_empty(), "空 Vec = 无可更新目标（产品契约）");
    }
}
