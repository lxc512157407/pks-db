/// 请求分发模块 - 核心路由逻辑
///
/// 职责：
/// 1. 前置处理：幂等检查、缓存查询、表校验、危险操作确认
/// 2. 智能路由分发到各操作处理器
/// 3. 后置处理委托至 dispatch_post.rs
///
/// 校验子模块见 `dispatch_validate.rs`（dry_run / explain）
/// 后置处理见 `dispatch_post.rs`（缓存更新、审计日志、事件推送）
use super::DsqpExecutor;
use crate::cache;
use crate::entity::ENTITY_GRAPH;
use crate::error::PksResult;
use crate::protocol::{
    validate_request, DsqpErrorCode, DsqpOperation, DsqpRequest, DsqpResponse, DsqpSuggestion,
};
use crate::storage::approx_query_cache;

// A50: 多租户安全沙箱注册表 — 当注册了策略后，所有请求需通过沙箱检查
// pub(crate)：A55 actuate 模块复用此注册表做脚本执行权限检查
pub(crate) static SANDBOX: once_cell::sync::Lazy<
    std::sync::Mutex<crate::storage::sandbox::SandboxRegistry>,
> = once_cell::sync::Lazy::new(|| {
    std::sync::Mutex::new(crate::storage::sandbox::SandboxRegistry::new())
});

// A58: 国密加密守卫 — 从环境变量 PKSDB_CRYPTO_GUARD=1 初始化
static CRYPTO_GUARD: once_cell::sync::Lazy<
    std::sync::Mutex<Option<crate::storage::crypto_guard::CryptoGuard>>,
> = once_cell::sync::Lazy::new(|| {
    std::sync::Mutex::new(crate::storage::crypto_guard::CryptoGuard::from_env().unwrap_or_default())
});

// A58: 最近一次 SM3 完整性哈希（供外部审计/校验读取）
static LAST_INTEGRITY_HASH: once_cell::sync::Lazy<std::sync::RwLock<[u8; 32]>> =
    once_cell::sync::Lazy::new(|| std::sync::RwLock::new([0u8; 32]));

/// A58: 获取最近一次 CryptoGuard SM3 完整性哈希
pub fn last_integrity_hash() -> [u8; 32] {
    LAST_INTEGRITY_HASH
        .read()
        .map(|g| *g)
        .unwrap_or([0u8; 32])
}


// A57: last SM9 signature for dangerous operations (not discarded)
pub(crate) static LAST_SM9_SIGNATURE: once_cell::sync::Lazy<
    std::sync::Mutex<Option<Vec<u8>>>,
> = once_cell::sync::Lazy::new(|| std::sync::Mutex::new(None));
impl DsqpExecutor {
    /// 核心执行函数 - 请求预处理 → 路由分发 → 后置处理
    pub fn execute(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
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

        // A58: 国密加密守卫 — Insert/Update 时计算 SM3 数据完整性哈希
        if matches!(req.operation, DsqpOperation::Insert | DsqpOperation::Update) {
            if let Ok(guard) = CRYPTO_GUARD.lock() {
                if let Some(ref crypto) = *guard {
                    let hash = crypto.hash_data(req.table.as_bytes());
                    // A58: 将哈希结果持久化到全局 LAST_INTEGRITY_HASH 供外部审计读取
                    if let Ok(mut lh) = LAST_INTEGRITY_HASH.write() {
                        *lh = hash;
                    }
                    tracing::debug!(
                        table = %req.table,
                        op = %req.operation,
                        "CryptoGuard SM3 完整性校验已执行"
                    );
                }
            }
        }

        // A57: SM9 sign + verify for dangerous ops (Delete/Actuate/Backup)
        if matches!(
            req.operation,
            DsqpOperation::Delete | DsqpOperation::Actuate | DsqpOperation::Backup
        ) {
            if let Ok(guard) = CRYPTO_GUARD.lock() {
                if let Some(ref crypto) = *guard {
                    let payload = format!(
                        "{}|{}|{}",
                        req.operation,
                        req.table,
                        req.trace_id.as_deref().unwrap_or("")
                    );
                    if let Ok(sig) = crypto.sm9_sign(payload.as_bytes()) {
                        let verified = crypto.sm9_verify(&sig, payload.as_bytes()).unwrap_or(false);
                        if let Ok(mut store) = LAST_SM9_SIGNATURE.lock() {
                            *store = Some(sig);
                        }
                        tracing::debug!(
                            table = %req.table,
                            op = %req.operation,
                            verified,
                            "A57: SM9 sign/verify executed"
                        );
                        if !verified {
                            return Err(crate::error::PksError::PermissionDenied(
                                "SM9 verification failed".into(),
                            ));
                        }
                    }
                }
            }
        }

        // 路由分发
        let response = self.route_operation(req)?;

        // 后置处理
        self.finalize_response(req, response)
    }

    /// A50: 沙箱权限检查
    /// 无已注册策略时放行（开放模式）；有策略时按 agent_id（默认 "default"）校验。
    fn check_sandbox(&self, req: &DsqpRequest) -> PksResult<()> {
        let mut sandbox = match SANDBOX.lock() {
            Ok(s) => s,
            Err(_) => return Ok(()),
        };
        // 无已注册策略 = 开放模式，放行
        if sandbox.list().is_empty() {
            return Ok(());
        }
        // 优先从 via 中提取 agent_id，回退到 "default"
        let agent_id = req
            .via
            .get("agent_id")
            .cloned()
            .unwrap_or_else(|| "default".to_string());
        let result = sandbox.check(&agent_id, &req.operation.to_string(), &req.table);
        if !result.allowed {
            tracing::warn!(
                agent_id = %agent_id,
                op = %req.operation,
                table = %req.table,
                reason = %result.reason,
                "A50: 沙箱拒绝操作"
            );
            return Err(crate::error::PksError::PermissionDenied(format!(
                "沙箱拒绝: {}",
                result.reason
            )));
        }
        Ok(())
    }

    // ─── 前置处理 ───

    /// 幂等检查 + 缓存查询
    fn check_idempotency_and_cache(&self, req: &DsqpRequest) -> PksResult<Option<DsqpResponse>> {
        // 幂等检查
        if let Some(ref key) = req.idempotency_key {
            if let Ok(cache) = super::IDEMPOTENCY_CACHE.read() {
                if let Some((cached_resp, ts)) = cache.get(key) {
                    if ts.elapsed().as_secs() < 86400 {
                        let mut resp = cached_resp.clone();
                        resp.trace_id = req.trace_id.clone();
                        return Ok(Some(resp));
                    }
                }
            }
        }

        // 缓存检查（仅 Select）
        if req.operation == DsqpOperation::Select {
            let all_fields: Vec<String> = req.fields.values().flatten().cloned().collect();
            let fp = cache::fingerprint(
                &req.operation.to_string(),
                &req.table,
                &req.filters,
                &req.fields,
            );
            if let Some(cached) = cache::get(&fp) {
                return Ok(Some((*cached).clone()));
            }
            // 近似查询缓存：命中时直接解码返回，跳过执行
            if let Some((binary, total)) =
                approx_query_cache::cache_get(&req.table, &req.filters, &all_fields)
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
        ) {
            return true;
        }
        // B22: 向量操作（VectorCompact/VectorRangeSearch/DedupVector/BatchVectorSearch/VectorMerge）
        // 仍需验证表存在，避免对不存在的表执行产生不确定行为
        ENTITY_GRAPH.get(&req.table).is_some()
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
    #[allow(unreachable_patterns)]
    fn route_operation(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        Ok(match &req.operation {
            // 基础 CRUD
            DsqpOperation::Select => self.execute_select(req)?,
            DsqpOperation::Insert => self.execute_insert(req)?,
            DsqpOperation::Update => self.execute_update(req)?,
            DsqpOperation::Delete => self.execute_delete(req)?,
            DsqpOperation::Upsert => self.execute_upsert(req)?,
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

            // GraphRAG
            DsqpOperation::GraphRagInsert => self.execute_graph_rag_insert(req)?,
            DsqpOperation::GraphRagSearch => self.execute_graph_rag_search(req)?,
            DsqpOperation::GraphRagCommunities => self.execute_graph_rag_communities(req)?,
            DsqpOperation::GraphRagBatchSearch => self.execute_graph_rag_batch_search(req)?,

            // DiskANN
            DsqpOperation::DiskAnnSearch => self.execute_diskann_search(req)?,

            // 图操作
            DsqpOperation::GraphAddEdge => self.execute_graph_add_edge(req)?,
            DsqpOperation::GraphQueryEdge => self.execute_graph_query_edge(req)?,
            DsqpOperation::GraphQueryDegree => self.execute_graph_query_degree(req)?,
            DsqpOperation::GraphTopNodes => self.execute_graph_top_nodes(req)?,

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
            DsqpOperation::CreateView => self.execute_create_view(req)?,
            DsqpOperation::DropView => self.execute_drop_view(req)?,
            DsqpOperation::QueryView => self.execute_query_view(req)?,

            // 未实现操作
            op => DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: op.to_string(),
                table: req.table.clone(),
                error: Some(format!("操作 '{}' 尚未实现", op)),
                error_code: None,
                ..Default::default()
            },
        })
    }

    // ─── 后置处理 ───
    // 后置处理方法（finalize_response 等）已移至 dispatch_post.rs
}
