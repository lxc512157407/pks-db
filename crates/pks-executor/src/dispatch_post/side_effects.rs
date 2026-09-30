//! 写副作用 / 审计扩展 / 元数据增强（自 dispatch_post.rs 1:1 下沉）。

use serde_json::Value;
use std::collections::HashMap;

use super::super::DsqpExecutor;
use crate::protocol::{ChangeEvent, ChangeEventType, DsqpOperation, DsqpRequest, DsqpResponse};

impl DsqpExecutor {
    /// 写操作后清除缓存 + 审计日志
    pub(crate) fn handle_write_side_effects(&self, req: &DsqpRequest, response: &DsqpResponse) {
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
                    "audit log write failed; operation executed but not recorded (possible lock poisoning)"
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
    pub(crate) fn audit_extend_for(&self, req: &DsqpRequest) -> Option<Value> {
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
    pub(crate) fn enrich_response_metadata(&self, req: &DsqpRequest, response: &mut DsqpResponse) {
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
}
