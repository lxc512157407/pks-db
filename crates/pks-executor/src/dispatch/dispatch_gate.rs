use super::*;
impl DsqpExecutor {
    /// 幂等检查 + 模式缓存检查 + 结果缓存查询
    pub(crate) fn check_idempotency_and_cache(
        &self,
        req: &DsqpRequest,
    ) -> PksResult<Option<DsqpResponse>> {
        // PITR 时间旅行（AS OF）：历史快照语义，绝不能命中/写入当前态缓存。
        // fingerprint 不含 as_of，若不短路，PITR 查询会命中相同 (op=Select, table,
        // filters, fields) 的普通 Select 缓存，错误返回当前态数据。故跳过全部缓存。
        if req.as_of.is_some() {
            return Ok(None);
        }
        // 幂等检查（C1：moka IdempotencyCache，有界 + TTL + LRU）
        if let Some(ref key) = req.idempotency_key {
            // check_or_reserve 原子检查 + 预占 pending sentinel：
            // - Hit(resp) → 返回缓存结果
            // - Pending → 另一个请求正在处理，拒绝（防并发双执行）
            // - Miss → 获准执行，sentinel 已插入，finalize 时替换为真实响应
            match self.idempotency_cache().check_or_reserve(key) {
                crate::protocol::IdempotencyHit::Hit(mut cached_resp) => {
                    cached_resp.trace_id = req.trace_id.clone();
                    return Ok(Some(*cached_resp));
                }
                crate::protocol::IdempotencyHit::Pending => {
                    return Err(crate::error::PksError::ValidationError(format!(
                        "request with idempotency_key '{}' is in progress; retry later",
                        key
                    )));
                }
                crate::protocol::IdempotencyHit::Miss => {
                    // 获准执行，继续后续流程
                }
            }
        }

        // 缓存检查（仅 Select）
        if req.operation == DsqpOperation::Select && req.transaction_id().is_none() {
            // ↑ 显式事务内禁用结果缓存：缓存命中会绕过 workspace（既不合并
            // pending 破坏 read-your-writes，也不记 snapshot 使 OCC 读集校验
            // 失去凭据）→ 基于过期缓存值的写覆盖已提交数据（丢失更新，
            // occ_lost_update_repro 复现：validate 无凭据放行 + flush 覆盖）。
            // 事务内 SELECT 一律回源走 workspace_pk_from_storage / merge 路径。
            // 工作项4：原模式缓存（CacheManager.plan_cache，pattern_fingerprint 键）
            // 是只写不读的死代码（命中后 TODO continue 原流程），已删除。
            // 计划缓存统一由 QueryPlanner.plan_cache 承担（planner_core.rs plan()
            // 首行查缓存），两套重复设施合并为生效的一套。

            // 精确值缓存检查
            //（all_fields 被 approx-query 分支的 approx_cache.get 使用）
            #[cfg_attr(not(feature = "approx-query"), allow(unused_variables))]
            let all_fields: Vec<String> = req.fields.values().flatten().cloned().collect();
            // BUG 修复（缓存 fp 不一致）：原 GET 用裸 req.table 计算 fingerprint，
            // 而 PUT（finalize_response）用 cache_table_key（带 instance_id 前缀），
            // 两者键不一致 → 缓存永不命中。统一为 cache_table_key，与 PUT 对齐。
            let cache_table = self.cache_table_key(&req.table);
            // 🔴 缓存跨用户中毒修复：fingerprint 必须含主体——过滤模式下不同
            // principal 的同表同 filters 查询结果不同（行级过滤后数据面不同），
            // 共享缓存键会让 alice 命中超管的缓存（或反之）。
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
            if let Some(cached) = self.cache_manager.get_result(&fp) {
                // trace_id 不随缓存回放：请求未携带时按本次请求重新生成
                //（§10.3.11 服务端自动生成语义——缓存命中的响应仍属"本次请求"；
                // 与 enrich 侧同源的 trace_id 模块实现）
                let mut resp = (*cached).clone();
                if req.trace_id.is_none() {
                    resp.trace_id = Some(crate::trace_id::generate_trace_id(
                        self.instance_id,
                        (req.filters.len() as u16) ^ (req.data.to_string().len() as u16),
                    ));
                }
                // 自适应缓存追踪：精确值缓存命中
                self.query_tracker.lock().track(
                    &req.table,
                    &req.operation.to_string(),
                    true,
                    resp.data.len() as u64,
                );
                return Ok(Some(resp));
            }
            // 近似查询缓存：命中时直接解码返回，跳过执行
            #[cfg(feature = "approx-query")]
            if let Some((binary, total)) = self.approx_cache.get(
                &req.table,
                &req.filters,
                &all_fields,
                &req.order_by,
                req.pagination.as_ref(),
                req.distinct,
            ) {
                let rows = approx_query_cache::decode_rows_binary(&binary);
                tracing::debug!(table = %req.table, rows = rows.len(), "approximate-query cache hit");
                // 自适应缓存追踪：近似缓存命中
                self.query_tracker.lock().track(
                    &req.table,
                    &req.operation.to_string(),
                    true,
                    rows.len() as u64,
                );
                return Ok(Some(crate::protocol::DsqpResponse {
                    status: "success".into(),
                    data: rows,
                    total: Some(total),
                    operation: req.operation.to_string(),
                    table: req.table.clone(),
                    trace_id: req.trace_id.clone(),
                    ..Default::default()
                }));
            }
        }
        Ok(None)
    }

    /// 实体表存在性检查
    pub(crate) fn verify_entity_table(&self, req: &DsqpRequest) -> bool {
        if matches!(
            req.operation,
            DsqpOperation::Begin
                | DsqpOperation::Commit
                | DsqpOperation::Rollback
                | DsqpOperation::Savepoint
                | DsqpOperation::RollbackToSavepoint
                | DsqpOperation::ReleaseSavepoint
                | DsqpOperation::ColumnarCreate
                | DsqpOperation::ColumnarInsert
                | DsqpOperation::ColumnarScan
                | DsqpOperation::ColumnarAggregate
                | DsqpOperation::ColumnarFilter
                | DsqpOperation::Backup
                | DsqpOperation::Restore
                | DsqpOperation::CreateView
                | DsqpOperation::DropView
                | DsqpOperation::QueryView
                | DsqpOperation::DropTable
                | DsqpOperation::Metrics
                | DsqpOperation::Actuate    // BUG-17-1 FIX: Actuate 需跳过表验证，否则安全检查会被绕过
                | DsqpOperation::Admin     // v1.6 S3：admin 双通道跳过表验证（create_table 创建新表，其余读操作不需表）
                | DsqpOperation::GraphAddEdge   // BUG-24-001 FIX: Graph操作跳过表验证，因为graph index动态创建
                | DsqpOperation::GraphQueryEdge
                | DsqpOperation::GraphQueryDegree
                | DsqpOperation::GraphTopNodes    // Phase 5 FIX: 遗漏导致 graph_top_nodes 对动态图表失败
            // DSQP spec §2.6-2.8：memory/watch 族非表操作。watch 事件缓冲按订阅
            // 表名键控（subscription_id→table 映射反查），poll 允许空 table；
            // memory 走 agent_memory 内部存储，不走 entity_graph。
            | DsqpOperation::Observe
            | DsqpOperation::Subscribe
            | DsqpOperation::Remember
            | DsqpOperation::Recall
            | DsqpOperation::Forget
            | DsqpOperation::GraphMatch    // v3.9: GraphStore 原生查询，KG 图动态创建
            | DsqpOperation::GraphKhop
            | DsqpOperation::GraphShortestPath
            | DsqpOperation::GraphPageRank
            // Kg* 系列：kg_graphs 内存注册表 get_or_create 动态建图（kg_ops.rs），
            // 不走 entity_graph 表——遗漏导致首次 KgAddTriple 即 TableNotFound。
            // 与 Graph* 豁免同语义（BUG-24-001/Phase 5 先例：动态图操作跳过表验证）。
            | DsqpOperation::KgAddTriple
            | DsqpOperation::KgQuery
            | DsqpOperation::KgPathQuery
            | DsqpOperation::KgTransitiveClosure
            | DsqpOperation::KgForwardReason
            | DsqpOperation::KgStats
                // v5.0: 空间索引操作列存表，不走 entity_graph 验证
                | DsqpOperation::SpatialBuildIndex
                | DsqpOperation::SpatialSearch
                | DsqpOperation::SpatialKnn
                | DsqpOperation::SpatialPersist
        ) {
            return true;
        }
        // B22: 向量操作（VectorCompact/VectorRangeSearch/DedupVector/BatchVectorSearch/VectorMerge）
        // 仍需验证表存在，避免对不存在的表执行产生不确定行为
        // P4.R1：改为查询实例级 entity_graph，杜绝跨实例共享全局注册表
        self.entity_graph.get(&req.table).is_some()
    }
}
