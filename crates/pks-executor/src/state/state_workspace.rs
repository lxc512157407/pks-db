use super::*;
// plan64 切片3b：txn_pending_rows 行视图构造用（Row/field_names/values 形态）
use pks_common::value::Row;
impl DsqpExecutor {
    /// 缓冲一条 Insert 到显式事务的工作集。
    ///
    /// **归属盖章（语句期语义：归属 = 会话操作者）**：入工作集前盖章——
    /// COMMIT 时 flush 不再改值（审计 New Value 与落盘值一致）。盖章失败
    /// （超管垃圾代写值）向上传播拒绝。
    pub(crate) fn buffer_insert(
        &self,
        txn_id: &str,
        table: &str,
        key: i64,
        mut values: HashMap<String, Value>,
        ttl_secs: Option<u64>,
    ) -> crate::error::PksResult<()> {
        if crate::auth::has_owner_field(
            &self
                .get_entity(table)
                .map(|e| e.fields.clone())
                .unwrap_or_default(),
        ) && let Some(p) = crate::auth::current_principal()
        {
            crate::auth::stamp_insert_row(&mut values, &p)?;
        }
        // 显式事务路径：与自动提交路径（execute_insert_locked）对齐，缓冲前先
        // 自动生成 $vector（表声明 embed 字段 / 全局 embed 命中文本时）。
        // fail-fast：嵌入失败则整条 insert 失败回滚，保证 SQL 行与向量同事务一致
        // （AI 原生库的核心卖点）。否则 $vector 缺位，COMMIT 时索引虽可由
        // rebuild_indexes 重生成一次，但**行本身的 VECTOR 列恒为 NULL**，
        // 违背「行 VECTOR 列是权威真值」原则。
        self.auto_embed_if_needed(table, &mut values)?;
        let mut ws = self.txn_workspace.lock();
        let tw = ws.entry(txn_id.to_string()).or_default();
        tw.table_mut(table).pending.insert(
            key,
            crate::write_buffer::PendingWrite::Insert {
                key,
                values,
                ttl_secs,
            },
        );
        Ok(())
    }

    /// 缓冲一条 Update 到显式事务的工作集。
    ///
    /// **归属防偷渡（B7）**：Update 永不改归属列——SET 里出现的 `_pks_owner`
    /// 剥离；put_mode 整行替换在 flush 时以原行 owner 强制覆写（见 persist 路径）。
    /// 2026-09-15 修复：合并 pending 而非覆盖——防止数据丢失。
    /// 若同 key 已有 pending Insert，Update 叠加到 Insert values（patch）或替换
    /// （put），刷盘走 Insert 语义正确落盘。若已有 pending Update，合并 values
    /// （多次 patch update 累积字段，不覆盖导致丢字段）。
    pub(crate) fn buffer_update(
        &self,
        txn_id: &str,
        table: &str,
        key: i64,
        mut values: HashMap<String, Value>,
        put_mode: bool,
    ) {
        crate::auth::strip_owner_from_update(&mut values);
        let mut ws = self.txn_workspace.lock();
        let tw = ws.entry(txn_id.to_string()).or_default();
        let tw = tw.table_mut(table);
        // 合并 pending 而非覆盖：防同 key 已缓冲 INSERT 被覆盖致数据丢失
        let entry = tw.pending.entry(key);
        match entry {
            std::collections::hash_map::Entry::Occupied(occupied) => {
                use crate::write_buffer::PendingWrite;
                match occupied.into_mut() {
                    // 已缓冲 INSERT：叠加 Update values 到 INSERT（patch 合并 / put 替换）
                    PendingWrite::Insert { values: ins_vals, .. } => {
                        if put_mode {
                            *ins_vals = values; // put 整行替换
                        } else {
                            // patch 语义：Update 字段覆盖 INSERT 同名字段
                            for (k, v) in values {
                                ins_vals.insert(k, v);
                            }
                        }
                        // TTL 保留原 INSERT 的（put_mode 替换 values 不带 ttl）
                    }
                    // 已缓冲 UPDATE：合并 values（多次 patch 累积；put 替换整行）
                    PendingWrite::Update { values: upd_vals, put_mode: prev_put, .. } => {
                        if put_mode {
                            *upd_vals = values;
                            *prev_put = true;
                        } else {
                            // patch 叠加：无论前次是 put 还是 patch，都累加字段
                            for (k, v) in values {
                                upd_vals.insert(k, v);
                            }
                            // put_mode 保持不变：前 put 后 patch 仍是 put 语义
                        }
                    }
                    // 已缓冲 DELETE：忽略（行已删，Update 匹配不到；匹配到也已删）
                    PendingWrite::Delete { .. } => {}
                }
            }
            std::collections::hash_map::Entry::Vacant(vacant) => {
                vacant.insert(crate::write_buffer::PendingWrite::Update {
                    key,
                    values,
                    put_mode,
                });
            }
        }
    }

    /// 缓冲一条 Delete 到显式事务的工作集。
    pub(crate) fn buffer_delete(&self, txn_id: &str, table: &str, key: i64) {
        let mut ws = self.txn_workspace.lock();
        let tw = ws.entry(txn_id.to_string()).or_default();
        tw.table_mut(table)
            .pending
            .insert(key, crate::write_buffer::PendingWrite::Delete { key });
    }

    /// 检查某 key 是否已被本事务的工作集标记为已存在（pending Insert/Update）。
    /// 用于 PK 重复检查：如果该事务自己已经 Insert 了这个 key，再 Insert 是重复。
    pub(crate) fn workspace_has_pending_insert(&self, txn_id: &str, table: &str, key: i64) -> bool {
        let ws = self.txn_workspace.lock();
        ws.get(txn_id)
            .and_then(|t| t.table(table))
            .map(|tw| {
                matches!(
                    tw.pending.get(&key),
                    Some(crate::write_buffer::PendingWrite::Insert { .. })
                )
            })
            .unwrap_or(false)
    }

    /// 检查某 key 是否已被本事务删除（pending Delete）。
    #[allow(dead_code)] // 与 workspace_is_insert 对称的读侧助手（读路径暂不消费 pending 删除）
    pub(crate) fn workspace_is_deleted(&self, txn_id: &str, table: &str, key: i64) -> bool {
        let ws = self.txn_workspace.lock();
        ws.get(txn_id)
            .and_then(|t| t.table(table))
            .map(|tw| tw.is_deleted(key))
            .unwrap_or(false)
    }

    /// 取出某事务的完整工作集（COMMIT 刷盘用），从 executor 移除。
    pub(crate) fn take_workspace(&self, txn_id: &str) -> Option<crate::write_buffer::TxnWorkspace> {
        self.txn_workspace.lock().remove(txn_id)
    }

    /// 只读查看某事务的工作集（不移除）——COMMIT 前重过闸门用（扫描 #3）：
    /// 闸门拒绝时事务保持活跃（workspace 未取走），用户可 ROLLBACK，不丢缓冲。
    pub(crate) fn peek_workspace(&self, txn_id: &str) -> Option<crate::write_buffer::TxnWorkspace> {
        self.txn_workspace.lock().get(txn_id).cloned()
    }

    /// plan64 切片3b（JOIN 读己写）：某事务在某表的 pending 写**行视图**。
    ///
    /// 返回该表全部 pending 行（Insert=新行、Update=存储旧行 PATCH 合并、
    /// Delete 不出行）——DataFusion 通道（pks_provider scan）把它合并进
    /// 存储扫描结果，使事务内 JOIN/复杂查询也能读到本事务未提交写（此前
    /// 仅 DSQP 单表路径有工作集可见性）。无该事务/该表无 pending → None
    /// （调用方零开销原路）。
    pub fn txn_pending_rows(&self, txn_id: &str, table: &str) -> Option<Vec<Row>> {
        let ws = self.txn_workspace.lock();
        let tw = ws.get(txn_id)?.tables.get(table)?;
        if tw.pending.is_empty() {
            return None;
        }
        let mut rows = Vec::with_capacity(tw.pending.len());
        for (key, pw) in &tw.pending {
            match pw {
                crate::write_buffer::PendingWrite::Insert { values, .. } => {
                    // 按 entity 字段序构造（缺列 Null——读侧语义，与 DSQP
                    // build_row_from_values 同源；DF 侧 overlay schema 全
                    // nullable，容忍进行中数据）
                    rows.push(self.build_row_from_values(table, *key, values.clone()));
                }
                crate::write_buffer::PendingWrite::Update { values, .. } => {
                    // delta 语义：存储旧行为 base PATCH（F7' 同款——缺列
                    // 填 Null 会丢 WHERE 命中）
                    let mut row = match self.storage.get(table, *key) {
                        Ok(Some(r)) => (*r).clone(),
                        _ => self.build_row_from_values(table, *key, values.clone()),
                    };
                    Self::merge_values_into_row(&mut row, values);
                    rows.push(row);
                }
                crate::write_buffer::PendingWrite::Delete { .. } => {}
            }
        }
        if rows.is_empty() {
            None
        } else {
            Some(rows)
        }
    }

    /// merge_values_into_row 的 pub 转发（切片3b 跨 crate 消费；逻辑同源）。
    pub fn merge_values_into_row_pub(row: &mut Row, values: &HashMap<String, Value>) {
        Self::merge_values_into_row(row, values);
    }

    /// plan64 切片3b：某事务在某表的 pending Delete 主键集（DF 读路径
    /// overlay 剔除存储扫描结果里的被删行）。无 → 空。
    pub fn txn_deleted_keys(&self, txn_id: &str, table: &str) -> Vec<i64> {
        let ws = self.txn_workspace.lock();
        ws.get(txn_id)
            .and_then(|w| w.tables.get(table))
            .map(|tw| {
                tw.pending
                    .iter()
                    .filter(|(_, pw)| {
                        matches!(pw, crate::write_buffer::PendingWrite::Delete { .. })
                    })
                    .map(|(k, _)| *k)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// plan64 切片6c：只读标志设置（PksDb::set_read_only 转发；引擎内单向）。
    pub fn set_read_only_flag(&self, value: bool) {
        self.read_only.store(value, std::sync::atomic::Ordering::Release);
    }

    /// 只读标志查询（观测面/SQL 门提示用）。
    pub fn is_read_only(&self) -> bool {
        self.read_only.load(std::sync::atomic::Ordering::Acquire)
    }

    /// 批量写闸门：整批 (op, table, key) 一次过 `run_before_gate_many`。
    ///
    /// # 用途（P0 修复 扫描 #6/#3）
    ///
    /// dispatch 入口对批量操作（ColumnarInsert/BulkInsert）只做表级检查
    /// （`req.key=None → key=0`，行级 RLS 拿不到真实行主键）。落盘前调用
    /// 本方法，用**真实行主键**整批过门——表级 O(1) 短路 + 行级 O(批)。
    ///
    /// # 性能契约
    ///
    /// - 未注册 registry → 零开销直接放行（嵌入式默认）。
    /// - 注册后：1 次 hook 调用（不是 N 次），内部 AllowAll/DenyAll O(1) 短路。
    /// - entries 构造是 O(批) 栈分配，与批量写自身的成本同阶，无额外放大。
    pub(crate) fn gate_batch_writes(
        &self,
        op: crate::storage::wal::WalOpType,
        table: &str,
        keys: &[i64],
    ) -> crate::error::PksResult<()> {
        let Some(reg) = self.hook_registry.as_ref() else {
            return Ok(());
        };
        let entries: Vec<crate::storage::wal::WalEntry> = keys
            .iter()
            .map(|&k| {
                crate::storage::wal::WalEntry::new(
                    crate::storage::wal::WalLsn(0),
                    crate::storage::wal::TxnId(0),
                    crate::storage::wal::WalLsn(0),
                    op,
                    table.to_string(),
                    k,
                    vec![],
                )
            })
            .collect();
        match reg.run_before_gate_many(&entries) {
            Some(Err(e)) => Err(e),
            Some(Ok(())) => Ok(()),
            None => Ok(()),
        }
    }
}
