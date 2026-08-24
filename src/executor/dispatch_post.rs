// test module 位于文件开头（从 dispatch.rs 拆分时的历史结构），非 test items 在其后
#![allow(clippy::items_after_test_module)]

#[cfg(test)]
mod tests {
    use super::record_lai_query;
    use crate::entity::EntityDef;
    use crate::storage::learned_index::AdaptiveRouter;
    use dashmap::DashMap;
    use serde_json::Value;
    use std::collections::HashMap;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::RwLock;

    #[test]
    fn l1_record_lai_query_recovers_from_poisoned_router_lock() {
        let router = RwLock::new(AdaptiveRouter::new());
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let _guard = router.write().expect("write lock should be available");
            panic!("poison adaptive router lock");
        }));

        let filters: HashMap<String, Value> = HashMap::new();
        let entity_graph: DashMap<String, EntityDef> = DashMap::new();
        record_lai_query(&router, "orders", &filters, Some(1), 10, &entity_graph);

        let guard = match router.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let features = guard.learner().get_features();
        assert_eq!(features.len(), 1);
        assert_eq!(features[0].table, "orders");
        assert_eq!(features[0].field, "_pk");
        assert_eq!(features[0].query_count, 1);
    }
}

use super::DsqpExecutor;
/// 请求后置处理模块 - 缓存刷新、审计日志、事件推送
///
/// 职责：
/// 1. 写操作后清除缓存 + 审计日志
/// 2. 丰富响应元数据（trace_id, has_more, 幂等缓存）
/// 3. 写操作事件推送（Observer 模式）
use super::utils::extract_table_filters;
use crate::cache;
use crate::entity::EntityDef;
use crate::error::PksResult;
use crate::protocol::{ChangeEvent, ChangeEventType, DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::ChangeOp;
#[cfg(feature = "learned-index")]
use crate::storage::learned_index::QueryType;
use dashmap::DashMap;
use serde_json::Value;
use std::collections::HashMap;

/// 记录查询模式到 LAI AdaptiveRouter
#[cfg(feature = "learned-index")]
fn record_lai_query(
    router: &std::sync::RwLock<crate::storage::learned_index::AdaptiveRouter>,
    table: &str,
    filters: &HashMap<String, Value>,
    matched_total: Option<u64>,
    table_total: u64,
    entity_graph: &DashMap<String, EntityDef>,
) {
    let mut router = match router.write() {
        Ok(router) => router,
        Err(poisoned) => {
            tracing::error!("L1: AdaptiveRouter lock poisoned; recovering inner state");
            poisoned.into_inner()
        }
    };
    let table_filters = extract_table_filters(filters, table, entity_graph);
    let query_type = classify_lai_query_type(&table_filters);
    let field = table_filters
        .keys()
        .next()
        .map(|s| s.as_str())
        .unwrap_or("_pk");
    let selectivity = matched_total
        .map(|t| (t as f32 / table_total.max(1) as f32).min(1.0))
        .unwrap_or(0.5);
    router.record_query(table, field, query_type, selectivity);
}

/// 根据过滤条件推断查询类型
#[cfg(feature = "learned-index")]
fn classify_lai_query_type(filters: &HashMap<String, Value>) -> QueryType {
    if filters.is_empty() {
        return QueryType::FullScan;
    }
    let has_range = filters.values().any(|v| {
        v.as_object().is_some_and(|obj| {
            obj.contains_key("$gt")
                || obj.contains_key("$gte")
                || obj.contains_key("$lt")
                || obj.contains_key("$lte")
                || obj.contains_key("$between")
        })
    });
    if has_range {
        QueryType::RangeScan
    } else {
        QueryType::PointLookup
    }
}

/// 从行数据或请求过滤器中提取 id（用于变更事件推送）。
///
/// **提取顺序**：
/// 1. `row.id` / `row._id`（Insert/Update 标准路径，支持 i64/u64/字符串数字）
/// 2. `row.id.$eq`（过滤器形式 `{"id": {"$eq": 42}}`）
/// 3. **Delete fallback**：`req.filters.id`（Delete response 通常不含行 id，必须从 filters 取）
#[allow(clippy::cognitive_complexity)] // ID 提取逻辑包含多层条件分支处理不同路径（row._id/row.id/过滤器/Delete fallback），拆分会破坏业务完整性
fn extract_change_id(req: &DsqpRequest, row: &HashMap<String, Value>) -> Option<i64> {
    // 尝试 "id" / "_id" 字段
    for key in &["id", "_id"] {
        if let Some(val) = row.get(*key) {
            let n = val
                .as_i64()
                .or_else(|| val.as_u64().map(|n| n as i64))
                .or_else(|| val.as_str().and_then(|s| s.parse::<i64>().ok()));
            if let Some(id) = n {
                return Some(id);
            }
        }
    }
    // 过滤器形式：{"id": {"$eq": 42}} 或 {"id": 42}
    if let Some(val) = row.get("id") {
        if let Some(obj) = val.as_object() {
            let n = obj.get("$eq").and_then(|eq| eq.as_i64());
            if let Some(id) = n {
                return Some(id);
            }
        } else if let Some(n) = val.as_i64() {
            return Some(n);
        }
    }
    // Delete fallback：Delete 操作的 response.data 通常为空，从 req.filters 提取 id。
    // 这是修复 W5 zset 删除不更新基数 bug 的关键路径。
    if matches!(req.operation, DsqpOperation::Delete) {
        for key in &["id", "_id"] {
            if let Some(val) = req.filters.get(*key) {
                let n = val.as_i64().or_else(|| val.as_u64().map(|n| n as i64));
                if let Some(id) = n {
                    return Some(id);
                }
            }
        }
    }
    None
}

impl DsqpExecutor {
    /// 后置处理：缓存刷新、审计日志、事件推送、结果缓存
    ///
    /// `gen_before`：Select 在读存储前捕获的表版本号（None 表示非 Select）。若 put
    /// 缓存前发现版本已前进（读窗口内有写提交），放弃缓存写入以避免中毒。
    pub(crate) fn finalize_response(
        &self,
        req: &DsqpRequest,
        mut response: DsqpResponse,
        gen_before: Option<u64>,
    ) -> PksResult<DsqpResponse> {
        self.handle_write_side_effects(req, &response);
        self.enrich_response_metadata(req, &mut response);
        self.dispatch_change_events(req, &response);
        self.handle_cache_and_idempotent(req, &mut response);

        if req.operation == DsqpOperation::Select {
            #[cfg(feature = "learned-index")]
            {
                let table_total = self
                    .storage
                    .count(&req.table)
                    .unwrap_or_else(|_| response.total.unwrap_or(1));
                record_lai_query(
                    &self.adaptive_router,
                    &req.table,
                    &req.filters,
                    response.total,
                    table_total,
                    &self.entity_graph,
                );
                tracing::debug!(table = %req.table, table_total, "query recorded for LAI");
            }

            let all_fields: Vec<String> = req.fields.values().flatten().cloned().collect();
            let cache_table = self.cache_table_key(&req.table);
            // 🔴 缓存跨用户中毒修复：与 GET 侧（dispatch.rs）一致，fingerprint
            // 含主体键（过滤模式下按 principal 隔离；off 档共享 "_" 不损命中率）。
            let fp = cache::fingerprint_for_subject(
                &req.operation.to_string(),
                &cache_table,
                &req.filters,
                &req.fields,
                &cache::fingerprint::cache_subject(),
                &req.order_by,
                req.pagination.as_ref(),
                req.distinct,
            );
            // 缓存中毒 fencing（Phase 2）：读窗口内有写提交（版本前进）则放弃缓存。
            // 写丢失（不缓存）比中毒（缓存过期数据）安全得多。
            let poisoned = match gen_before {
                Some(g) if response.error.is_none() => g != self.read_generation(&req.table),
                _ => false,
            };
            if poisoned {
                tracing::warn!(
                    table = %req.table,
                    "缓存写入被 generation fencing 拦截（读窗口内有写提交，防中毒）"
                );
            } else {
                // F6: 迁移到实例级 cache_manager（原全局 cache::put 已移除；TTL 由 ResultCache 内置）
                let _ = self
                    .cache_manager
                    .put_result(fp, response.clone(), &cache_table);
            }
            // S-3: 使用实例级 approx_cache，并用 req.table（非 cache_table）
            // 因为缓存已是实例隔离，无需 instance_id 前缀；这也修复了原先
            // cache_get 用 req.table 但 cache_put 用 cache_table 导致键不匹配、
            // 缓存永远不命中的 bug。
            #[cfg(feature = "approx-query")]
            self.approx_cache.put(
                self.observers.as_ref(),
                &req.table,
                &req.filters,
                &all_fields,
                &req.order_by,
                req.pagination.as_ref(),
                req.distinct,
                response.data.clone(),
                response.total.unwrap_or(0),
            );
            // 自适应缓存追踪：SELECT 执行到此处 = 缓存未命中（命中路径在 check_cache 提前返回）
            {
                let mut tracker = self.query_tracker.lock();
                tracker.track(
                    &req.table,
                    &req.operation.to_string(),
                    false, // 到 finalize_response 的 SELECT 必然未命中缓存
                    response.data.len() as u64,
                );
            }
            return Ok(response);
        }
        Ok(response)
    }

    /// 写操作后清除缓存 + 审计日志
    fn handle_write_side_effects(&self, req: &DsqpRequest, response: &DsqpResponse) {
        if matches!(
            req.operation,
            DsqpOperation::Insert
                | DsqpOperation::Update
                | DsqpOperation::Delete
                | DsqpOperation::Upsert
                | DsqpOperation::BulkInsert
                | DsqpOperation::BulkUpsert
        ) {
            // F6: 迁移到实例级 cache_manager
            self.cache_manager
                .invalidate_table(&self.cache_table_key(&req.table));
            // 🟠-1 修复（审计报告 27）：approx_cache 与 exact cache 失效路径对称化。
            // 原本 approx_cache 仅经 observer 回调失效，而 observer 仅在
            // extract_change_id 返回 Some(id) 时触发——无 id/_id 列的表写操作不触发
            // observer，approx_cache 会服务陈旧数据直到 60s TTL 过期。此处与 exact
            // cache 一样无条件失效，用 req.table（与 put 一致）。
            #[cfg(feature = "approx-query")]
            self.approx_cache.invalidate_table(&req.table);
            // 缓存中毒 fencing（Phase 2）：推进表版本号，使读窗口跨越本次写提交的
            // SELECT 放弃缓存写入。幂等（多次 fetch_add 无害）。
            self.bump_generation(&req.table);
        }

        if matches!(
            req.operation,
            DsqpOperation::Insert
                | DsqpOperation::Update
                | DsqpOperation::Delete
                | DsqpOperation::Upsert
                | DsqpOperation::BulkInsert
                | DsqpOperation::BulkUpsert
                | DsqpOperation::Actuate
                | DsqpOperation::Saga
                | DsqpOperation::Pipeline
                // 安全修复：Backup/Restore 必须审计。Backup 是完整数据库外泄操作，
                // 原实现遗漏了 Backup → 攻击者可静默导出全库到任意路径且无审计记录。
                | DsqpOperation::Backup
                | DsqpOperation::Restore
                // 补充审计：以下写操作也应记录
                | DsqpOperation::KgAddTriple
                | DsqpOperation::GraphAddEdge
                | DsqpOperation::GraphRagInsert
                | DsqpOperation::ColumnarCreate
                | DsqpOperation::ColumnarInsert
                | DsqpOperation::CreateView
                | DsqpOperation::Remember
                | DsqpOperation::Forget
                | DsqpOperation::AutoEmbedConfig
                | DsqpOperation::SpatialBuildIndex
                | DsqpOperation::DropView
                | DsqpOperation::DropTable
                | DsqpOperation::VectorCompact
        ) {
            // 安全修复：审计写入失败不再静默忽略（fail-open）。
            // 原实现 `let _ =` 丢弃错误，锁中毒后所有操作无审计记录。
            // 现在记录 warning 日志（不阻塞主流程，但留下痕迹供运维排查）。
            if let Err(e) = self.audit_manager.audit(
                "mcp-agent",
                crate::protocol::audit_log::AuditInput {
                    operation: &req.operation.to_string(),
                    table: &req.table,
                    filters: &req.filters,
                    result: if response.error.is_some() {
                        "error"
                    } else {
                        "success"
                    },
                    rows_affected: response.data.len() as u64,
                    trace_id: req.trace_id.as_deref(),
                    ip: None,
                    extend: None,
                    old_value: response.old_values.as_ref(),
                    new_value: response.new_values.as_ref(),
                },
            ) {
                tracing::error!(
                    error = %e,
                    operation = %req.operation,
                    table = %req.table,
                    "审计日志写入失败！操作已执行但未被记录（可能是锁中毒）"
                );
            }
        }
    }

    /// 丰富响应元数据：trace_id, has_more, integrity_hash
    fn enrich_response_metadata(&self, req: &DsqpRequest, response: &mut DsqpResponse) {
        let hash = self.last_integrity_hash();
        if hash != [0u8; 32] {
            const HEX_CHARS: &[u8; 16] = b"0123456789abcdef";
            let mut hex_str = String::with_capacity(64);
            for &byte in &hash {
                hex_str.push(HEX_CHARS[(byte >> 4) as usize] as char);
                hex_str.push(HEX_CHARS[(byte & 0x0f) as usize] as char);
            }
            response.integrity_hash = Some(hex_str);
        }

        if let Some(ref tid) = req.trace_id {
            response.trace_id = Some(tid.clone());
        }

        if let (Some(total), Some(page), Some(page_size)) =
            (response.total, response.page, response.page_size)
            && page_size > 0
        {
            response.has_more = Some((page * page_size) < total);
        }
    }

    /// 幂等结果缓存（C1：moka IdempotencyCache）
    fn handle_cache_and_idempotent(&self, req: &DsqpRequest, response: &mut DsqpResponse) {
        if let Some(ref key) = req.idempotency_key {
            // finalize 用真实响应替换 pending sentinel。仅成功响应走此路径——
            // 错误路径的分类缓存在 execute()（dispatch.rs）：确定性错误缓存
            // 错误响应、瞬态错误由 RAII guard 清 sentinel 允许重试。
            self.idempotency_cache().finalize(key, response);
        }
    }

    /// 写操作事件推送（Observer 模式）
    fn dispatch_change_events(&self, req: &DsqpRequest, response: &DsqpResponse) {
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
    fn dispatch_row_change(
        &self,
        req: &DsqpRequest,
        row: &HashMap<String, Value>,
        event_type: &ChangeEventType,
    ) -> bool {
        let id = match extract_change_id(req, row) {
            Some(id) => id,
            None => return false,
        };
        let event = ChangeEvent {
            event_type: event_type.clone(),
            table: req.table.clone(),
            id,
            data: req.data_map(),
            timestamp: self.observers.current_timestamp(),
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
}
