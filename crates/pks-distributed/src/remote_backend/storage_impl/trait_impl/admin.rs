//! admin 域方法体（自 trait_impl.rs 抽壳下沉，方法体 1:1）。

use super::*;

impl RemoteShardBackend {

    pub(crate) fn flush__shell(&self) -> PksResult<()> {
        self.local.flush()
    }

    pub(crate) fn begin__shell(&self, txn_id: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
        self.local.begin(txn_id)
    }

    pub(crate) fn commit__shell(&self, txn_id: &str) -> PksResult<()> {
        self.local.commit(txn_id)
    }

    pub(crate) fn rollback__shell(&self, txn_id: &str) -> PksResult<()> {
        self.local.rollback(txn_id)
    }

    pub(crate) fn prepare_two_phase__shell(&self, txn_id: &str, ops: &[(String, i64)]) -> PksResult<()> {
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

    pub(crate) fn commit_two_phase__shell(&self, txn_id: &str) -> PksResult<()> {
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

    pub(crate) fn rollback_two_phase__shell(&self, txn_id: &str) -> PksResult<()> {
        let coord = self.two_phase.as_ref().ok_or_else(|| {
            PksError::Internal("RemoteShardBackend: TwoPhaseCoordinator not configured".into())
        })?;
        let r = coord.rollback(txn_id);
        // 同上：终态路径顺手清扫。
        coord.evict_stale(std::time::Duration::from_secs(600));
        r
    }

    pub(crate) fn needs_two_phase__shell(&self, ops: &[(String, i64)]) -> PksResult<bool> {
        match self.two_phase.as_ref() {
            Some(coord) => coord.needs_two_phase(ops),
            None => Ok(false),
        }
    }

    pub(crate) fn inject_entity_graph__shell(&self, graph: Arc<dashmap::DashMap<String, EntityDef>>) {
        // 注入 schema：本地注入 + 走 Raft 日志（DDL 同理）
        self.local.inject_entity_graph(Arc::clone(&graph));
        // P2x：留存副本——update/update_atomic 展开 schema 全宽位置序取字段序用
        *self.entity_graph.write() = Some(graph);
    }

    pub(crate) fn table_has_field__shell(&self, table: &str, field: &str) -> bool {
        self.local.table_has_field(table, field)
    }
}
