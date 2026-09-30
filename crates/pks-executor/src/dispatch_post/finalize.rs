//! finalize_response 主入口（自 dispatch_post.rs 1:1 下沉）。

use serde_json::Value;
use std::collections::HashMap;

#[cfg(feature = "learned-index")]
use super::record_lai_query;
use super::super::DsqpExecutor;
use crate::cache;
use crate::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use crate::error::PksResult;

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
                    "cache write blocked by generation fencing (poison prevention)"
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
}
