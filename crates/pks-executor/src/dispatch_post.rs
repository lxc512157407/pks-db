// test module 位于文件开头（从 dispatch.rs 拆分时的历史结构），非 test items 在其后
#![allow(clippy::items_after_test_module)]

// learned-index feature 依赖的测试体随 feature 门控（单测 crate 时 default=[]
// 不含 learned-index，shim 不可达——与 lib.rs:143 的 cfg 门同构）
#[cfg(all(test, feature = "learned-index"))]
mod tests {
    use super::record_lai_query;
    use super::DsqpExecutor;
    use crate::entity::EntityDef;
    use crate::protocol::response::DsqpResponse;
    use crate::storage::learned_index::AdaptiveRouter;
    use dashmap::DashMap;
    use serde_json::json;
    use serde_json::Value;
    use std::collections::HashMap;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::RwLock;

    #[cfg(feature = "payload_formats")]
    use arrow_array::{Array, BooleanArray, Float64Array, Int64Array, StringArray};
    #[cfg(feature = "payload_formats")]
    use arrow_ipc::reader::StreamReader;
    #[cfg(feature = "payload_formats")]
    use arrow_schema::DataType;
    #[cfg(feature = "payload_formats")]
    use base64::Engine;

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

    // ── v1.6 S4 验收：Arrow 往返 + JSON wire 零变化 ──────────────────

    /// 验证 DsqpResponse 默认序列化不含 v1.6 新增字段（wire 零变化）。
    #[test]
    fn s4_json_wire_zero_change() {
        let v = serde_json::to_value(&DsqpResponse::ok_empty("select", "t")).unwrap();
        // v1.6 新增字段仅在显式设置时出现
        assert!(v.get("response_format").is_none(), "response_format 应 skip_serializing_if");
        assert!(v.get("data_arrow").is_none(), "data_arrow 应 skip_serializing_if");
        assert!(v.get("impact").is_none());
        assert!(v.get("confirm_token").is_none());
        // 原有字段不变
        assert_eq!(v.get("status").and_then(|s| s.as_str()), Some("success"));
        assert_eq!(v.get("operation").and_then(|s| s.as_str()), Some("select"));
    }

    /// 验证 encode_data_arrow 空数据返回 None（不触发编码）。
    #[cfg(feature = "payload_formats")]
    #[test]
    fn s4_encode_data_arrow_empty_returns_none() {
        let result = DsqpExecutor::encode_data_arrow(&[]);
        assert!(result.is_none());
    }

    /// 验证 encode_data_arrow 往返：编码 → 解码 → 行数据相等。
    #[cfg(feature = "payload_formats")]
    #[test]
    fn s4_encode_data_arrow_roundtrip() {
        let data: Vec<HashMap<String, Value>> = vec![
            HashMap::from([
                ("id".into(), json!(1)),
                ("name".into(), json!("alice")),
                ("score".into(), json!(95.5)),
                ("active".into(), json!(true)),
            ]),
            HashMap::from([
                ("id".into(), json!(2)),
                ("name".into(), json!("bob")),
                ("score".into(), json!(87.0)),
                ("active".into(), json!(false)),
            ]),
        ];

        let b64 = DsqpExecutor::encode_data_arrow(&data).expect("encode 应成功");
        assert!(!b64.is_empty());

        // 解码 base64 → Arrow IPC stream
        let bytes = base64::engine::general_purpose::STANDARD.decode(&b64).unwrap();
        let mut reader = arrow_ipc::reader::StreamReader::try_new(bytes.as_slice(), None).unwrap();
        let batch = reader.next().unwrap().unwrap();

        // 验证 schema 列名与类型
        let schema = batch.schema();
        let fields: Vec<_> = schema.fields().iter().map(|f| f.name()).collect();
        assert_eq!(fields, vec!["id", "name", "score", "active"]);

        // 验证行数据还原
        let rows: Vec<HashMap<String, Value>> = (0..batch.num_rows())
            .map(|i| {
                let mut row = HashMap::new();
                for (col_idx, col_name) in fields.iter().enumerate() {
                    let col = batch.column(col_idx);
                    let val = match col.data_type() {
                        arrow_schema::DataType::Int64 => {
                            let arr = col.as_any().downcast_ref::<arrow_array::Int64Array>().unwrap();
                            Value::Number(if arr.is_null(i) { 0.into() } else { arr.value(i).into() })
                        }
                        arrow_schema::DataType::Float64 => {
                            let arr = col.as_any().downcast_ref::<arrow_array::Float64Array>().unwrap();
                            Value::Number(serde_json::Number::from_f64(if arr.is_null(i) { 0.0 } else { arr.value(i) }).expect("f64 非 NaN/inf 必可转 Number"))
                        }
                        arrow_schema::DataType::Boolean => {
                            let arr = col.as_any().downcast_ref::<arrow_array::BooleanArray>().unwrap();
                            Value::Bool(if arr.is_null(i) { false } else { arr.value(i) })
                        }
                        arrow_schema::DataType::Utf8 => {
                            let arr = col.as_any().downcast_ref::<arrow_array::StringArray>().unwrap();
                            Value::String(if arr.is_null(i) { String::new() } else { arr.value(i).to_string() })
                        }
                        _ => Value::Null,
                    };
                    row.insert(col_name.to_string(), val);
                }
                row
            })
            .collect();

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].get("id").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(rows[0].get("name").and_then(|v| v.as_str()), Some("alice"));
        assert_eq!(rows[0].get("score").and_then(|v| v.as_f64()), Some(95.5));
        assert_eq!(rows[0].get("active").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(rows[1].get("id").and_then(|v| v.as_u64()), Some(2));
        assert_eq!(rows[1].get("name").and_then(|v| v.as_str()), Some("bob"));
    }
}

use super::DsqpExecutor;
#[cfg(feature = "learned-index")]
use super::utils::extract_table_filters;
use crate::cache;
#[cfg(feature = "learned-index")]
use crate::entity::EntityDef;
use crate::error::PksResult;
use crate::protocol::{ChangeEvent, ChangeEventType, DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::ChangeOp;
#[cfg(feature = "learned-index")]
use crate::storage::learned_index::QueryType;
#[cfg(feature = "learned-index")]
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

        // v1.6 S4：Arrow 载荷编码（response_format="arrow" 时触发；
        // select/aggregate 两读路径；写响应数据量小维持 json）。
        // plan51 A' 出口字节门（对称入口 validate.rs 的 MAX_DATA_ARROW_B64_LEN）：
        // 编码后 base64 超限即回退 JSON——data_arrow 缺省、data 保持原行，
        // 客户端按协议 v1.6 回退读 data。不引入新错误码：大结果集改走
        // JSON 分页是既有的正常路径，非错误。
        // plan51 §5.3 小结果下限（MIN_ARROW_ROWS）：行数低于阈值时小结果
        // 走 arrow 反而付 IPC schema/base64 固定成本（可能比查询本身还贵），
        // 回退 JSON 同 A' 语义。初值 32 为保守结构阈值（IPC 帧头+schema+
        // base64 膨胀在小结果的占比量级），P0 直通 release 基准后按实测
        // 交叉点校准（dsqp_e2e_bench 宽表用例对比直通 vs JSON 延迟即得）。
        #[cfg(feature = "payload_formats")]
        if req.response_format.as_deref() == Some("arrow")
            && matches!(
                req.operation,
                DsqpOperation::Select | DsqpOperation::Aggregate
            )
            && response.error.is_none()
            && response.data.len() >= crate::arrow_util::MIN_ARROW_ROWS
            && let Some(b64) =
                crate::arrow_util::encode_data_arrow_bounded(&response.data, crate::arrow_util::MAX_DATA_ARROW_B64_LEN)
        {
            response.data_arrow = Some(b64);
            response.data.clear();
            response.response_format = Some("arrow".to_string());
        }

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

            //（all_fields 被 approx-query 分支的 approx_cache.put 使用）
            #[cfg_attr(not(feature = "approx-query"), allow(unused_variables))]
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
            } else if self.ttl_manager.has_table_ttl(&req.table) {
                // TTL 表不进结果缓存：缓存失效只挂写路径，TTL 过期不触发
                // 失效——缓存的 TTL 行会在过期后持续回放（spec §5.3 失效语义）
                tracing::debug!(
                    table = %req.table,
                    "skip result cache: table has TTL registrations"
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
            //
            // v1.6 S4 审计扩展：
            // - agent_id 修正——原 "mcp-agent" 常量使所有主体归因失真；改取
            //   task-local principal_ctx（无认证退化为常量，与 distributed
            //   钩子路径 adapters/ 模块同语义——ADR-039 主体口径要求）。
            // - extend 写 {meta_why, meta_approval, intent_match_result}
            //   （on_behalf_of 先例，零 schema 变更）。
            let audit_agent_id = crate::intent_gate::gate::current_subject();
            let extend = self.audit_extend_for(req);
            if let Err(e) = self.audit_manager.audit(
                &audit_agent_id,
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
                    extend: extend.as_ref(),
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

    /// v1.6 S4：审计 extend 载荷——`{meta_why, meta_approval, intent_match_result}`。
    ///
    /// - `meta_why`/`meta_approval`：请求意图声明原值留痕（合规证据）。
    /// - `intent_match_result`：闸门 L1 判定（matched|observed），经放行戳
    ///   thread_local 传递；非闸门操作（无戳）不写该键。
    ///
    /// 三键全空时返回 None（零 schema 变更，on_behalf_of 先例）。
    fn audit_extend_for(&self, req: &DsqpRequest) -> Option<Value> {
        let meta = req.meta.as_ref();
        let why = meta.and_then(|m| m.why.as_deref());
        let approval = meta.and_then(|m| m.approval.as_ref());
        let match_result = crate::intent_gate::stamp::intent_match_result();
        if why.is_none() && approval.is_none() && match_result.is_none() {
            return None;
        }
        let mut obj = serde_json::Map::new();
        if let Some(why) = why {
            obj.insert("meta_why".into(), Value::String(why.to_string()));
        }
        if let Some(ap) = approval {
            obj.insert("meta_approval".into(), ap.clone());
        }
        if let Some(m) = match_result {
            obj.insert("intent_match_result".into(), Value::String(m.to_string()));
        }
        Some(Value::Object(obj))
    }

    /// 丰富响应元数据：trace_id, has_more, integrity_hash, rows_affected
    #[allow(clippy::cognitive_complexity)]
    fn enrich_response_metadata(&self, req: &DsqpRequest, response: &mut DsqpResponse) {
        // plan35：版本协商回显（spec §10.3.3）。仅请求显式声明 protocol_version
        // 时回显服务端版本 + 支持操作清单（宏 all_operation_names() 派生——
        // 单一事实源）；未协商响应不含两字段，wire 零变化（golden 基线不动）。
        if req.protocol_version.is_some() {
            response.protocol_version =
                Some(crate::protocol::DsqpOperation::SUPPORTED_PROTOCOL_VERSION.to_string());
            response.supported_operations = Some(
                crate::protocol::DsqpOperation::all_operation_names()
                    .into_iter()
                    .map(String::from)
                    .collect(),
            );
        }

        let hash = self.last_integrity_hash();
        if hash != [0u8; 32] {
            const HEX_CHARS: &[u8; 16] = b"0123456789abcdef";
            let mut hex_str = String::with_capacity(64);
            for &byte in &hash {
                // HEX_CHARS 索引恒 < 16，get 防御性访问
                if let Some(&hi) = HEX_CHARS.get((byte >> 4) as usize) {
                    hex_str.push(hi as char);
                }
                if let Some(&lo) = HEX_CHARS.get((byte & 0x0f) as usize) {
                    hex_str.push(lo as char);
                }
            }
            response.integrity_hash = Some(hex_str);
        }

        // §四 变更响应（D3）：写操作成功响应统一 rows_affected 一等字段——
        // insert/update/delete/upsert/saga/pipeline 以 total/data.len 落账；
        // 读路径不设（wire 零变化）。替代已删除的 inserted/updated/deleted 旧写法。
        if response.error.is_none()
            && matches!(
                req.operation,
                crate::protocol::DsqpOperation::Insert
                    | crate::protocol::DsqpOperation::Update
                    | crate::protocol::DsqpOperation::Delete
                    | crate::protocol::DsqpOperation::Upsert
                    | crate::protocol::DsqpOperation::BulkInsert
                    | crate::protocol::DsqpOperation::BulkUpsert
            )
        {
            let rows = response
                .total
                .unwrap_or(response.data.len() as u64);
            response.rows_affected = Some(rows);
        }

        if let Some(ref tid) = req.trace_id {
            response.trace_id = Some(tid.clone());
        } else {
            // §10.3.11：请求未携带 trace_id 时服务端自动生成 UUID 回显
            //（D2 收口：此前仅回显不生成——AI 侧无法串联无追踪请求；
            // 生成实现收敛到 trace_id 模块，与缓存命中侧同源）
            response.trace_id = Some(crate::trace_id::generate_trace_id(
                self.instance_id,
                (req.filters.len() as u16) ^ (req.data.to_string().len() as u16),
            ));
        }

        if let (Some(total), Some(page), Some(page_size)) =
            (response.total, response.page, response.page_size)
            && page_size > 0
        {
            response.has_more = Some((page * page_size) < total);
        }

        // DSQP v1.6 §10.3.16 observe 档：标签不命中放行时以 warning 回传
        // INTENT_MISMATCH（matched 判定不产生警告；同栈 stamp 探测，跨请求零残留）。
        if crate::intent_gate::stamp::intent_match_result() == Some("observed") {
            response.warnings.push(crate::protocol::DsqpWarning {
                code: "INTENT_MISMATCH".into(),
                message: "meta.why does not match the table's intent policy \
                     (governance_mode=observe); operation allowed and audited".to_string(),
                fields: None,
            });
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

// ── plan51 A' 出口字节门（独立模块：不依赖 learned-index feature 门，
//    该门仅服务上方 LAI 测试模块）───────────────────────────────────
#[cfg(test)]
mod a_prime_gate_tests {
    use serde_json::json;
    use std::collections::HashMap;

    /// 对称性断言：出口门常量与入口门（pks-protocol validate.rs）同值。
    /// 两门各持一份字面量（跨 crate 引 const 会拉协议依赖，不值得），
    /// 用断言钉死同步——任一侧改动未跟随即测试红。
    #[test]
    fn a_prime_gate_symmetric_with_entry_gate() {
        // 入口门字面量口径：64MB×1.37（validate.rs 同式）
        let entry_gate: usize = (64u64 * 1024 * 1024 * 137 / 100) as usize;
        assert_eq!(
            crate::arrow_util::MAX_DATA_ARROW_B64_LEN, entry_gate,
            "出口门必须与入口门同值对称（64MB×1.37）"
        );
    }

    /// 门行为：超限返回 None（回退 JSON），不超限正常编码。
    /// 阈值参数化避免单测构造 64MB 数据。
    #[cfg(feature = "payload_formats")]
    #[test]
    fn a_prime_gate_over_limit_returns_none() {
        let data: Vec<HashMap<String, serde_json::Value>> = vec![HashMap::from([
            ("id".into(), json!(1)),
            ("name".into(), json!("alice")),
        ])];
        let encoded = crate::arrow_util::encode_data_arrow(&data).expect("编码应成功");
        assert!(!encoded.is_empty());

        // 阈值小于产物长度 → None（回退 JSON 语义）
        assert!(crate::arrow_util::encode_data_arrow_bounded(&data, encoded.len() - 1).is_none());
        // 阈值恰等于产物长度 → 放行（边界含）
        assert!(crate::arrow_util::encode_data_arrow_bounded(&data, encoded.len()).is_some());
    }
}
