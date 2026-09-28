use super::*;
impl PaxBackend {
    /// 保存事务快照（回滚用）
    pub(crate) fn save_txn_snapshot(
        &self,
        txn_id: Option<&str>,
        table: &str,
        key: i64,
        old_row: Option<Row>,
    ) -> PksResult<()> {
        let Some(txn_id) = txn_id else {
            return Ok(());
        };
        let mut txns = self.transactions.write();
        let Some(txn) = txns.get_mut(txn_id) else {
            return Ok(());
        };
        // 安全防护：事务写入放大上限。
        // 防止攻击者在单个事务中累积海量变更（如循环插入 100 万行），
        // 导致 commit 时 WAL fsync 阻塞 + 内存暴涨。
        // 限制每个事务最多 100,000 个快照条目（约等于 10 万行写入）。
        const MAX_TXN_SNAPSHOTS: usize = 100_000;
        if txn.snapshot.len() >= MAX_TXN_SNAPSHOTS {
            return Err(PksError::CapacityExceeded(format!(
                "transaction write amplification limit reached: {} entries (max {}). \
                 Split into smaller transactions.",
                txn.snapshot.len(),
                MAX_TXN_SNAPSHOTS
            )));
        }
        let snapshot_key = format!("{}:{}", table, key);
        txn.snapshot.entry(snapshot_key).or_insert_with(|| {
            old_row
                .map(|r| row_snapshot_bytes(&r, table))
                .unwrap_or_default()
        });
        Ok(())
    }
    /// 回滚事务：从快照恢复旧行或删除新增行
    pub(crate) fn do_rollback(&self, txn_id: &str) -> PksResult<()> {
        let txn = self.transactions.write().remove(txn_id);
        if let Some(txn) = txn {
            // W7: 从活跃事务集合移除
            self.timestamp_oracle.rollback(txn.begin_ts);
            for (snapshot_key, bytes) in txn.snapshot {
                let Some((table, key_str)) = snapshot_key.split_once(':') else {
                    continue;
                };
                let Ok(key) = key_str.parse::<i64>() else {
                    continue;
                };
                if bytes.is_empty() {
                    self.delete_binary(table, key)?;
                } else {
                    // 🔴 修复（2026-09-28 第七轮审计发现）：此处原用 `deserialize_row`
                    // ——那是 P4.R1 后的**兼容版**（内部按空 field_names 解码，
                    // 文档明确写"storage 层应优先使用 deserialize_row_with_graph"）。
                    // 而 `row_snapshot_bytes` → `serialize_row` 走的是 **V3 格式**
                    // （字段名不内嵌字节流，解码必须查 schema）。两者不匹配 →
                    // V3 字节在无 schema 下解不出 → `None` → **rollback 静默不恢复**
                    // （实测：纯 pax 键与热区键两种场景 rollback 后均读到新值）。
                    // 现有唯一回滚测试 `txn_rollback_restores_snapshot` 把"是否
                    // 恢复"排除在断言外，缺陷因此从未暴露。
                    // 修：改用带实例级 entity_graph 的解码入口（P4.R1 指定做法）。
                    if let Some(row) =
                        pks_bitcask::bitcask_backend::serialize::deserialize_row_with_graph(
                            &bytes,
                            table,
                            &self.entity_graph_arc(),
                        )
                    {
                        let values: Vec<CompactValue> = row.values.into_vec();
                        self.insert_binary(table, key, &values)?;
                    }
                }
            }
        }
        Ok(())
    }
    /// 测试辅助：读取指定表/块/列的 zone_map 统计信息（铁律 17 方案 2）
    #[doc(hidden)]
    pub fn zone_map_of(
        &self,
        table: &str,
        block_idx: usize,
        col_idx: usize,
    ) -> Option<crate::zone_map::ZoneMap> {
        let table_arc = self.tables.get(table)?;
        let t = table_arc.lock();
        t.blocks
            .get(block_idx)?
            .columns
            .get(col_idx)?
            .zone_map
            .clone()
    }
    /// 记录表在 bitcask 热区的一次命中（学习率 touch）。
    /// get/scan 命中 bitcask 时调用，更新 EWMA 频率 + 刷新 TTL。
    pub(crate) fn touch_heat(&self, table: &str) {
        // 表级学习率 touch（per-key touch 在 get 路径单独调）
        self.hot_region.touch(table, 0); // key=0 仅触发表级 predictor
    }
    /// 判断表的 bitcask 热区是否处于"热"状态。
    /// 热表跳过旋转（保留行存，点查快）。
    pub fn is_table_hot(&self, table: &str) -> bool {
        self.hot_region.is_table_hot(table)
    }
}
