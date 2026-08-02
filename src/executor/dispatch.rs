/// 请求分发模块 - 核心路由逻辑
///
/// 职责：
/// 1. 前置处理：幂等检查、缓存查询、表校验、危险操作确认
/// 2. 智能路由分发到各操作处理器
/// 3. 后置处理委托至 dispatch_post.rs
///
/// 安全守卫（沙箱 + 国密）见 `dispatch_guard.rs`
/// 校验子模块见 `dispatch_validate.rs`（dry_run / explain）
/// 后置处理见 `dispatch_post.rs`（缓存更新、审计日志、事件推送）
use super::DsqpExecutor;
use crate::cache;
use crate::error::PksResult;
use crate::protocol::{
    DsqpErrorCode, DsqpOperation, DsqpRequest, DsqpResponse, DsqpSuggestion, validate_request,
};
use crate::storage::approx_query_cache;

impl DsqpExecutor {
    /// 核心执行函数 - 请求预处理 → 路由分发 → 后置处理
    ///
    /// Plan 10 M2：在执行链外层埋点，统一记录 query_count / error_count / latency。
    /// 实际逻辑委托至 execute_dispatch，保证 Err 路径也被统计。
    pub fn execute(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // metrics 自身查询不计入，避免观测自身导致计数膨胀
        let is_metrics_op = req.operation == DsqpOperation::Metrics;
        let started = std::time::Instant::now();

        let result = self.execute_dispatch(req);

        // 统一埋点：Ok 且 response.error 为 None 视为成功；Err 或带 error 视为失败
        let success = result.as_ref().map(|r| r.error.is_none()).unwrap_or(false);
        self.record_metrics(is_metrics_op, started, success);
        result
    }

    /// 实际执行链：预处理 → 路由 → 后置（不含埋点）
    fn execute_dispatch(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        validate_request(req, self.max_limit)?;

        // 前置处理：幂等 / 缓存 / 表校验 / 确认
        if let Some(cached) = self.check_idempotency_and_cache(req)? {
            return Ok(cached);
        }
        if !self.verify_entity_table(req) {
            return Err(crate::error::PksError::TableNotFound(req.table.clone()));
        }
        if let Some(reject) = self.check_dangerous_confirm(req)? {
            return Ok(reject);
        }

        // A50: 多租户安全沙箱检查 — 仅当已注册沙箱策略时生效（默认开放模式）
        self.check_sandbox(req)?;

        // M2: 国密加密守卫提取为独立方法
        self.crypto_pre_check(req)?;

        // 缓存中毒防护（Phase 2）：Select 在读存储前捕获当前表版本号，put 缓存时
        // 校验——若期间有写提交使版本前进，则放弃缓存写入（结果可能过期，写丢失
        // 比中毒安全）。非 Select 操作无需 fencing。
        let gen_before = if req.operation == DsqpOperation::Select {
            Some(self.read_generation(&req.table))
        } else {
            None
        };

        // 路由分发
        let response = self.route_operation(req)?;

        // 后置处理
        self.finalize_response(req, response, gen_before)
    }

    /// Plan 10 M2：记录查询指标（成功/失败 + 延迟）
    ///
    /// 跳过 metrics 自身查询，避免观测自身导致计数膨胀。
    fn record_metrics(&self, skip: bool, started: std::time::Instant, success: bool) {
        if skip {
            return;
        }
        let latency_us = started.elapsed().as_micros() as u64;
        self.metrics.record_query(success, latency_us);
    }

    // ─── 前置处理 ───

    /// 幂等检查 + 模式缓存检查 + 结果缓存查询
    fn check_idempotency_and_cache(&self, req: &DsqpRequest) -> PksResult<Option<DsqpResponse>> {
        // 幂等检查
        if let Some(ref key) = req.idempotency_key {
            // TOCTOU 修复：使用写锁检查并预占位（reservation）。
            // 原实现只用读锁检查，两个并发请求带相同 key 都会 miss → 双执行。
            // 修复后：检查时用写锁，miss 则立即插入 sentinel（pending 标记），
            // 后续相同 key 的请求会命中 sentinel 并被拒绝。
            if let Ok(mut cache) = self.idempotency_cache().write() {
                if let Some((cached_resp, ts)) = cache.get(key) {
                    if ts.elapsed().as_secs() < 86400 {
                        // 检查是否为 pending sentinel（防止并发双执行）
                        if cached_resp.status == "__pending__" {
                            return Err(crate::error::PksError::ValidationError(format!(
                                "idempotency_key '{}' 的请求正在处理中，请稍后重试", key
                            )));
                        }
                        let mut resp = cached_resp.clone();
                        resp.trace_id = req.trace_id.clone();
                        return Ok(Some(resp));
                    }
                }
                // 未命中或已过期：插入 pending sentinel 预占位
                cache.insert(
                    key.clone(),
                    (DsqpResponse {
                        status: "__pending__".into(),
                        data: vec![],
                        total: None,
                        operation: String::new(),
                        table: String::new(),
                        ..Default::default()
                    }, std::time::Instant::now()),
                );
            }
        }

        // 缓存检查（仅 Select）
        if req.operation == DsqpOperation::Select {
            // 工作项4：原模式缓存（CacheManager.plan_cache，pattern_fingerprint 键）
            // 是只写不读的死代码（命中后 TODO continue 原流程），已删除。
            // 计划缓存统一由 QueryPlanner.plan_cache 承担（planner_core.rs plan()
            // 首行查缓存），两套重复设施合并为生效的一套。

            // 精确值缓存检查
            let all_fields: Vec<String> = req.fields.values().flatten().cloned().collect();
            // BUG 修复（缓存 fp 不一致）：原 GET 用裸 req.table 计算 fingerprint，
            // 而 PUT（finalize_response）用 cache_table_key（带 instance_id 前缀），
            // 两者键不一致 → 缓存永不命中。统一为 cache_table_key，与 PUT 对齐。
            let cache_table = self.cache_table_key(&req.table);
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &cache_table,
                &req.filters,
                &req.fields,
            );
            if let Some(cached) = self.cache_manager.get_result(&fp) {
                return Ok(Some((*cached).clone()));
            }
            // 近似查询缓存：命中时直接解码返回，跳过执行
            if let Some((binary, total)) =
                self.approx_cache.get(&req.table, &req.filters, &all_fields)
            {
                let rows = approx_query_cache::decode_rows_binary(&binary);
                tracing::debug!(table = %req.table, rows = rows.len(), "近似查询缓存命中");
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
    fn verify_entity_table(&self, req: &DsqpRequest) -> bool {
        if matches!(
            req.operation,
            DsqpOperation::Begin
                | DsqpOperation::Commit
                | DsqpOperation::Rollback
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
                | DsqpOperation::GraphAddEdge   // BUG-24-001 FIX: Graph操作跳过表验证，因为graph index动态创建
                | DsqpOperation::GraphQueryEdge
                | DsqpOperation::GraphQueryDegree
                | DsqpOperation::GraphTopNodes    // Phase 5 FIX: 遗漏导致 graph_top_nodes 对动态图表失败
                | DsqpOperation::GraphMatch    // v3.9: GraphStore 原生查询，KG 图动态创建
                | DsqpOperation::GraphKhop
                | DsqpOperation::GraphShortestPath
                | DsqpOperation::GraphPageRank
                // v5.0: 空间索引操作列存表，不走 entity_graph 验证
                | DsqpOperation::SpatialBuildIndex
                | DsqpOperation::SpatialSearch
                | DsqpOperation::SpatialKnn
        ) {
            return true;
        }
        // B22: 向量操作（VectorCompact/VectorRangeSearch/DedupVector/BatchVectorSearch/VectorMerge）
        // 仍需验证表存在，避免对不存在的表执行产生不确定行为
        // P4.R1：改为查询实例级 entity_graph，杜绝跨实例共享全局注册表
        self.entity_graph.get(&req.table).is_some()
    }

    /// 危险操作二次确认 + dry_run / explain 分发
    fn check_dangerous_confirm(&self, req: &DsqpRequest) -> PksResult<Option<DsqpResponse>> {
        // dry_run / explain 子路由
        if req.dry_run.unwrap_or(false) {
            return Ok(Some(self.execute_dry_run(req)));
        }
        if req.explain.unwrap_or(false) {
            return Ok(Some(self.execute_explain(req)));
        }

        // 危险操作检查
        let is_dangerous = matches!(
            req.operation,
            DsqpOperation::Actuate
                | DsqpOperation::Backup
                | DsqpOperation::Restore
                | DsqpOperation::DropView
                | DsqpOperation::VectorCompact
        );
        // A74: 检查 confirm 值是否为真正的确认（yes/true/confirm/1），而非仅检查存在性
        let confirmed = req
            .confirm
            .as_ref()
            .map(|c| matches!(c.as_str(), "yes" | "true" | "confirm" | "1"))
            .unwrap_or(false);
        if is_dangerous && !confirmed {
            return Ok(Some(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: req.operation.to_string(),
                table: req.table.clone(),
                error: Some(format!(
                    "操作 '{}' 需要二次确认，请在请求中添加 \"confirm\": \"yes\" 后重试",
                    req.operation
                )),
                error_code: Some(DsqpErrorCode::ConfirmRequired),
                retryable: Some(true),
                suggestion: Some(DsqpSuggestion {
                    message: format!("添加 confirm: \"yes\" 到请求中即可执行 {}", req.operation),
                    corrected_query: None,
                }),
                ..Default::default()
            }));
        }
        Ok(None)
    }

    // ─── 路由分发 ───

    /// 智能路由分发：按操作类型分发到对应处理器
    // B80: match 已穷尽所有 DsqpOperation 变体，`op =>` 兜底分支在当前代码中
    // 是 unreachable。但保留它是为了**向前兼容防御**：新增枚举变体时若忘记添加
    // match 分支，兜底会返回"尚未实现"错误而非编译失败，避免破坏性变更。
    // 因此保留 #[allow(unreachable_patterns)] 并在此明确记录设计意图。
    #[allow(unreachable_patterns, clippy::too_many_lines)]
    fn route_operation(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        Ok(match &req.operation {
            // 基础 CRUD
            DsqpOperation::Select => self.execute_select(req)?,
            DsqpOperation::Insert => self.execute_insert(req)?,
            DsqpOperation::Update => self.execute_update(req)?,
            DsqpOperation::Delete => self.execute_delete(req)?,
            DsqpOperation::Upsert => self.execute_upsert(req)?,
            // W8：批量操作复用单条路径（execute_insert 已支持 data 数组批量写入）
            DsqpOperation::BulkInsert => self.execute_insert(req)?,
            DsqpOperation::BulkUpsert => self.execute_upsert(req)?,
            DsqpOperation::Aggregate => self.execute_aggregate(req)?,

            // 事务管理
            DsqpOperation::Begin => self.execute_begin(req)?,
            DsqpOperation::Commit => self.execute_commit(req)?,
            DsqpOperation::Rollback => self.execute_rollback(req)?,
            DsqpOperation::Saga => self.execute_saga(req)?,
            DsqpOperation::Pipeline => self.execute_pipeline(req)?,

            // 向量检索
            DsqpOperation::VectorSearch => self.execute_vector_search(req)?,
            DsqpOperation::TextSearch => self.execute_text_search(req)?,
            DsqpOperation::HybridSearch => self.execute_hybrid_search(req)?,

            // Agent Memory
            DsqpOperation::Observe => self.execute_observe(req)?,
            DsqpOperation::Subscribe => self.execute_subscribe(req)?,
            DsqpOperation::Remember => self.execute_remember(req)?,
            DsqpOperation::Recall => self.execute_recall(req)?,
            DsqpOperation::Forget => self.execute_forget(req)?,

            // 外部动作和远程调用
            DsqpOperation::Actuate => self.execute_actuate(req)?,
            DsqpOperation::Call => self.execute_call(req)?,

            // Auto-Embed
            DsqpOperation::AutoEmbedConfig => self.execute_auto_embed_config(req)?,
            DsqpOperation::AutoEmbedStatus => self.execute_auto_embed_status(req)?,
            DsqpOperation::AutoEmbed => self.execute_auto_embed(req)?,

            // GraphRAG
            DsqpOperation::GraphRagInsert => self.execute_graph_rag_insert(req)?,
            DsqpOperation::GraphRagSearch => self.execute_graph_rag_search(req)?,
            DsqpOperation::GraphRagCommunities => self.execute_graph_rag_communities(req)?,
            DsqpOperation::GraphRagBatchSearch => self.execute_graph_rag_batch_search(req)?,

            // DiskANN
            DsqpOperation::DiskAnnSearch => self.execute_diskann_search(req)?,

            // v5.0: 空间索引（R-Tree）
            DsqpOperation::SpatialBuildIndex => {
                super::spatial_ops::execute_spatial_build_index(self, req)?
            }
            DsqpOperation::SpatialSearch => {
                super::spatial_ops::execute_spatial_search(self, req)?
            }
            DsqpOperation::SpatialKnn => {
                super::spatial_ops::execute_spatial_knn(self, req)?
            }

            // 图操作
            DsqpOperation::GraphAddEdge => self.execute_graph_add_edge(req)?,
            DsqpOperation::GraphQueryEdge => self.execute_graph_query_edge(req)?,
            DsqpOperation::GraphQueryDegree => self.execute_graph_query_degree(req)?,
            DsqpOperation::GraphTopNodes => self.execute_graph_top_nodes(req)?,
            // v3.9: GraphStore 原生图查询
            DsqpOperation::GraphMatch => self.execute_graph_match(req)?,
            DsqpOperation::GraphKhop => self.execute_graph_khop(req)?,
            DsqpOperation::GraphShortestPath => self.execute_graph_shortest_path(req)?,
            DsqpOperation::GraphPageRank => self.execute_graph_pagerank(req)?,

            // 知识图谱
            DsqpOperation::KgAddTriple => self.execute_kg_add_triple(req)?,
            DsqpOperation::KgQuery => self.execute_kg_query(req)?,
            DsqpOperation::KgPathQuery => self.execute_kg_path_query(req)?,
            DsqpOperation::KgTransitiveClosure => self.execute_kg_transitive_closure(req)?,
            DsqpOperation::KgForwardReason => self.execute_kg_forward_reason(req)?,
            DsqpOperation::KgStats => self.execute_kg_stats(req)?,

            // 去重
            DsqpOperation::DedupCheck => self.execute_dedup_check(req)?,
            DsqpOperation::DedupFind => self.execute_dedup_find(req)?,

            // ALT-Index
            DsqpOperation::AltIndexBuild => self.execute_alt_index_build(req)?,
            DsqpOperation::AltIndexLookup => self.execute_alt_index_lookup(req)?,
            DsqpOperation::AltIndexStats => self.execute_alt_index_stats(req)?,

            // CAMAL 调优
            DsqpOperation::CamalTune => self.execute_camal_tune(req)?,
            DsqpOperation::CamalStatus => self.execute_camal_status(req)?,

            // 列存操作
            DsqpOperation::ColumnarCreate => self.execute_columnar_create(req)?,
            DsqpOperation::ColumnarInsert => self.execute_columnar_insert(req)?,
            DsqpOperation::ColumnarScan => self.execute_columnar_scan(req)?,
            DsqpOperation::ColumnarAggregate => self.execute_columnar_aggregate(req)?,
            DsqpOperation::ColumnarFilter => self.execute_columnar_filter(req)?,

            // 备份/恢复
            DsqpOperation::Backup => self.execute_backup(req)?,
            DsqpOperation::Restore => self.execute_restore(req)?,

            // 索引维护
            DsqpOperation::VectorCompact => self.execute_vector_compact(req)?,
            DsqpOperation::VectorRangeSearch => self.execute_vector_range_search(req)?,
            DsqpOperation::DedupVector => self.execute_vector_dedup(req)?,

            // v3.8 论文优化
            DsqpOperation::BatchVectorSearch => self.execute_batch_vector_search(req)?,
            DsqpOperation::VectorMerge => self.execute_vector_merge(req)?,
            DsqpOperation::VectorStats => self.execute_vector_stats(req)?,
            DsqpOperation::CreateView => self.execute_create_view(req)?,
            DsqpOperation::DropView => self.execute_drop_view(req)?,
            DsqpOperation::QueryView => self.execute_query_view(req)?,
            DsqpOperation::DropTable => self.execute_drop_table(req)?,

            // Plan 10 M3：metrics 查询
            DsqpOperation::Metrics => self.execute_metrics(req)?,

            // 未实现操作
            // B80: 兜底分支返回 Err 而非 Ok(error_response)，让调用方能区分"成功执行但返回错误状态"和"操作不支持"
            op => {
                return Err(crate::error::PksError::InvalidOperation(format!(
                    "操作 '{}' 尚未实现",
                    op
                )));
            }
        })
    }

    // ─── 后置处理 ───
    // 后置处理方法（finalize_response 等）已移至 dispatch_post.rs
}
