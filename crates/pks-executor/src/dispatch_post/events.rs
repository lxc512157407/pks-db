//! 缓存幂等 / 变更事件分发 / Arrow 编解码关联函数（自 dispatch_post.rs 1:1 下沉）。

use serde_json::Value;
use std::collections::HashMap;

use super::extract_change_id;
use super::super::DsqpExecutor;
use crate::protocol::{ChangeEvent, ChangeEventType, DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::ChangeOp;

impl DsqpExecutor {
    /// 幂等结果缓存（C1：moka IdempotencyCache）
    pub(crate) fn handle_cache_and_idempotent(&self, req: &DsqpRequest, response: &mut DsqpResponse) {
        if let Some(ref key) = req.idempotency_key {
            // finalize 用真实响应替换 pending sentinel。仅成功响应走此路径——
            // 错误路径的分类缓存在 execute()（dispatch.rs）：确定性错误缓存
            // 错误响应、瞬态错误由 RAII guard 清 sentinel 允许重试。
            self.idempotency_cache().finalize(key, response);
        }
    }

    /// 写操作事件推送（Observer 模式）
    pub(crate) fn dispatch_change_events(&self, req: &DsqpRequest, response: &DsqpResponse) {
        if !matches!(
            req.operation,
            DsqpOperation::Insert
                | DsqpOperation::Update
                | DsqpOperation::Delete
                | DsqpOperation::BulkInsert
                | DsqpOperation::BulkUpsert
        ) {
            return;
        }

        let event_type = match req.operation {
            DsqpOperation::Insert | DsqpOperation::BulkInsert => ChangeEventType::Insert,
            DsqpOperation::Update => ChangeEventType::Update,
            DsqpOperation::Delete => ChangeEventType::Delete,
            // W8：BulkUpsert 按 Insert 事件类型分发（upsert 语义：存在则更新，不存在则插入）
            DsqpOperation::Upsert | DsqpOperation::BulkUpsert => ChangeEventType::Insert,
            _ => return,
        };

        // Delete 操作的 response.data 通常为空（response 只含删除计数，不含行 id），
        // 用 req.filters 作为 fallback row，使 extract_change_id 能从 filters.id 提取。
        let effective_rows: Vec<&HashMap<String, Value>> =
            if response.data.is_empty() && matches!(req.operation, DsqpOperation::Delete) {
                vec![&req.filters]
            } else {
                response.data.iter().collect()
            };
        let mut dispatched = false;
        for row in effective_rows {
            if self.dispatch_row_change(req, row, &event_type) {
                dispatched = true;
            }
        }
        // 批量 Delete 无 id 场景：dispatched=false 表示无法精确定位行，跳过事件分发
        let _ = dispatched;
    }

    /// 为单行构造并分发变更事件（observer + change_bus + CDC + Z-set）。
    /// 返回 true 表示成功提取到 id 并已分发；false 表示无法精确定位行（跳过）。
    pub(crate) fn dispatch_row_change(
        &self,
        req: &DsqpRequest,
        row: &HashMap<String, Value>,
        event_type: &ChangeEventType,
    ) -> bool {
        // id 提取：字面 "id"/"_id" 优先；否则按表主键字段名回退。
        //（UPDATE 响应行来自存储读取，不带 insert 路径注入的 "id" 键——
        // 任意非 "id" 主键表的 update 事件曾在此整体丢失）
        let id = match extract_change_id(req, row).or_else(|| {
            let pk = self
                .get_entity(&req.table)
                .and_then(|e| e.primary_key().map(|f| f.name.clone()));
            pk.and_then(|pk| row.get(&pk))
                .and_then(|v| v.as_i64().or_else(|| v.as_u64().map(|n| n as i64)))
        }) {
            Some(id) => id,
            None => return false,
        };
        let event = ChangeEvent {
            event_type: event_type.clone(),
            table: req.table.clone(),
            id,
            data: req.data_map(),
            timestamp: self.observers.next_event_timestamp(),
        };
        self.observers.dispatch_event(event);

        let change_op = match event_type {
            ChangeEventType::Insert => ChangeOp::Insert,
            ChangeEventType::Update => ChangeOp::Update,
            ChangeEventType::Delete => ChangeOp::Delete,
        };
        let key = id.to_string();
        self.change_bus
            .notify(&req.table, key.as_bytes(), change_op);

        // D9: CDC 变更事件 fan-out（单节点路径，wal_hook 在分布式入口走）。
        // 把变更转为 CdcEvent 并 fan_out 到已注册的 remote observer。
        #[cfg(feature = "distributed")]
        if let Some(ref cdc_mgr) = self.cdc_manager {
            use crate::distributed::cdc::{CdcChangeSet, CdcEvent};

            let node_id = cdc_mgr.node_id();
            let ev = CdcEvent {
                table: req.table.clone(),
                id,
                change_type: event_type.clone(),
                after: req.data_map(),
                lsn: 0, // 单节点无 WAL LSN，用 timestamp 做序号
                timestamp: self.observers.current_timestamp(),
                source_node: node_id,
            };
            let changeset = CdcChangeSet {
                events: vec![ev],
                start_lsn: 0,
                end_lsn: 0,
                commit_index: 0,
                leader_id: node_id,
            };
            cdc_mgr.fan_out_changeset(&changeset);
        }

        // D6: 负载均衡请求数计数（每次 DML 成功后递增）
        #[cfg(feature = "distributed")]
        if let Some(ref scaler) = self.cluster_scaler {
            // 对所有已注册 serving 节点递增（本节点处理了这次请求）
            for node in scaler.serving_nodes() {
                node.inc_requests();
            }
        }

        // W5: DBSP Z-set 增量更新 — 每次 Insert/Update/Delete 后维护 Z-set 状态
        if let Ok(mut zv) = self.zset_view.write() {
            zv.apply_change(&req.table, key.as_bytes(), change_op);
        }
        true
    }

    // ── v1.6 S4：Arrow 载荷编码（委托 arrow_util）─────────────────────

    /// 将 `Vec<HashMap<String, Value>>` 编码为 Arrow IPC stream 的 base64。
    /// 实现见 `arrow_util.rs`（此处 delegte 保持历史位置）。
    #[cfg(feature = "payload_formats")]
    pub fn encode_data_arrow(data: &[HashMap<String, Value>]) -> Option<String> {
        crate::arrow_util::encode_data_arrow(data)
    }

    /// 将 base64(Arrow IPC stream) 解码为 `Vec<HashMap<String, Value>>`。
    /// 对称 encode_data_arrow：请求侧 Arrow 载荷解码供 BulkInsert 消费。
    #[cfg(feature = "payload_formats")]
    pub fn decode_data_arrow(
        b64: &str,
    ) -> Result<Vec<HashMap<String, Value>>, String> {
        crate::arrow_util::decode_data_arrow(b64)
    }
}
