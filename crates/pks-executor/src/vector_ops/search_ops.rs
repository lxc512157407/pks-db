//! 向量搜索操作模块
//!
//! 职责：
//! 1. 向量相似度搜索（HNSW / 暴力扫描）+ 元数据过滤 + 分页
//! 2. 二进制元数据匹配辅助函数
//! 3. 搜索结果构建辅助函数

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::vector::VectorId;
use crate::storage::vector::transql::QueryFeatures;
use pks_common::value::CompactValue;
use serde_json::json;
use std::sync::Arc;
// VT1: 测量真实搜索延迟，用于 RL 反馈（替代之前的 1000/reward 近似）
use std::time::Instant;

use super::search_ops_helpers::*;

impl DsqpExecutor {
    /// 执行向量搜索
    ///
    /// 支持三种增强功能：
    /// - `filters`: 元数据过滤（二进制 KV 匹配，无需 JSON 解析）
    /// - `pagination`: 分页（offset + limit）
    /// - `vector_field`: 多向量字段选择
    pub fn execute_vector_search(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // OPT-5: 零预处理管道 — 优先使用客户端已归一化的向量，跳过服务端归一化
        //
        // 客户端提供 vector_normalized 时直接用于搜索，减少 5-10% 延迟。
        // 否则回退到原始 vector 字段（向后兼容）。
        let query = req
            .vector_normalized
            .as_ref()
            .or(req.vector.as_ref())
            .ok_or_else(|| PksError::ValidationError("VectorSearch requires the vector field".into()))?;

        // §10.3.3: 向量维度上限检查
        const MAX_VECTOR_DIM: usize = 4096;
        if query.len() > MAX_VECTOR_DIM {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: "VectorSearch".into(),
                table: req.table.clone(),
                error: Some(format!(
                    "vector dimension {} exceeds limit {}",
                    query.len(),
                    MAX_VECTOR_DIM
                )),
                error_code: Some(crate::protocol::DsqpErrorCode::VectorDimLimit),
                retryable: Some(false),
                ..Default::default()
            });
        }

        let k = req.top_k.unwrap_or(10);

        // plan24 P1-B：向量行级 owner pre-filter——与 Select 读路径共用
        // apply_owner_read_filter 的 strip-then-inject 语义。Inject(组) 转
        // {"$in":[...]} 进 filters，由 match_binary_meta 在 ANN 候选筛选时
        // 按向量元数据过滤（写入侧 index_single_vector_field 已把归属章注入
        // 元数据）；DenyAll → fail-closed 拒绝；Skip → 原语义不变。
        let mut effective_filters = req.filters.clone();
        crate::auth::apply_owner_read_filter(
            &mut effective_filters,
            &req.table,
            self.get_entity(&req.table)
                .is_some_and(|e| crate::auth::has_owner_field(&e.fields)),
        )?;

        let _index_read_guard = self.index_rebuild_lock.read();
        let store_key = Self::vector_store_key(&req.table, req.vector_field.as_deref());

        // C3 修复：搜索是只读操作，使用 read() 获取 HashMap 读锁，
        // clone Arc 后立即释放读锁，避免持有写锁阻塞并发搜索。
        let store_arc = {
            let stores = self
                .vector_stores()
                .read()
                .map_err(|e| PksError::Internal(format!("failed to get vector index: {}", e)))?;
            match stores.get(&store_key) {
                Some(s) => Arc::clone(s),
                None => {
                    return Ok(DsqpResponse {
                        status: "success".into(),
                        data: vec![],
                        total: Some(0),
                        operation: "VectorSearch".into(),
                        table: req.table.clone(),
                        error: None,
                        error_code: None,
                        ..Default::default()
                    });
                }
            }
        }; // HashMap 读锁在此释放

        let mut store = store_arc.lock();

        // ---- TranSQL+ 数据库内推理 (SIGMOD 2025 + Google Proxy Model SIGMOD 2026) ----
        // 使用实例持久引擎，RL 反馈跨请求累积（Plan 4 Phase 3：从全局 static 迁移）
        //
        // 性能快赢（2026-10-22）：TransQL 写锁仅覆盖「推理」本身（classify +
        // intent_to_params + A12 重建派发），搜索执行 / 结果回填 / RL feedback 均
        // 移出写锁。A12 整图 HNSW 重建原在热路径内同步执行（同时持 store 锁），是尾
        // 延迟主因，改为派发后台线程；feedback 改为 best-effort。均不影响单次查询正确性。
        let query_norm = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        let features = QueryFeatures {
            query_norm,
            filter_count: effective_filters.len(),
            top_k: k,
            dataset_size: store.len(),
            dimensions: query.len(),
        };

        // 推理 span：仅 classify + intent_to_params（含 A12 重建派发），结束后立即释放写锁
        let (intent, params) = {
            let mut transql = self
                .transql_engine()
                .write()
                .map_err(|e| PksError::Internal(format!("failed to acquire TransQL engine lock: {}", e)))?;

            // 推理 1: 查询意图分类（在线学习 softmax 分类器）
            let intent = transql.classify_query(&features);

            // A12: 消费 index_needs_rebuild 标志 — 漂移检测触发真正的 HNSW 索引重建。
            // 原实现在热路径内同步 snapshot + rebuild + 换图（同时持 store 锁），是尾延迟主因；
            // 改为派发后台线程：当前查询先返回，后台在线程取得 store 锁后执行重建
            // （重建幂等，晚一步不影响正确性）。
            if transql.index_needs_rebuild {
                transql.index_needs_rebuild = false;
                let sa = Arc::clone(&store_arc);
                std::thread::spawn(move || {
                    let mut s = sa.lock();
                    let vectors = s.snapshot();
                    let cfg = s.config();
                    // dim/metric 先拷值：config() 借用 s，与下方 &mut s 的
                    // mem::replace 构成 E0502——拷贝出值后借用即结束。
                    let (dim, metric) = (cfg.dim, cfg.metric);
                    let new_hnsw = crate::storage::hnsw_persist::rebuild_hnsw_from_vectors(
                        &vectors, dim, metric,
                    );
                    // 替换底层 HNSW 索引：丢弃旧图（含陈旧邻居/压缩状态），用全新建图接管
                    let rebuilt = vectors.len();
                    let _old = std::mem::replace(&mut s.router.hnsw, new_hnsw);
                    tracing::warn!(
                        rebuilt_vectors = rebuilt,
                        dim,
                        "A12: deferred HNSW rebuild off hot path (background thread)"
                    );
                });
            }

            // 推理 2: RL 自动调参（UCB1 多臂老虎机选择最优 ef/nprobe）
            let params = transql.intent_to_params(intent);
            (intent, params)
        };

        // 用 RL 优化后的参数执行搜索（ef_multiplier 影响搜索深度）
        // C5 修复：无过滤场景也应使用 ef_multiplier，否则 RL 调参对纯向量搜索无效。
        // 有过滤时基于过滤后候选集大小放大，无过滤时基于 k 放大（HNSW ef 参数）。
        let base = k.max(10);
        let expansion = (base as f32 * params.ef_multiplier.max(1.0)) as usize;

        // 智能路由：根据请求参数和距离度量选择最优搜索算法
        // 路由优先级：via["algorithm"] 显式指定 > WorkloadTuner 智能推荐 > 距离度量自动路由 > 默认 search
        let user_algo = req.via.get("algorithm").map(|s| s.as_str());
        let metric = store.config().metric;

        // 🟠-18.12 修复：删除误导性 log-only 分支。
        // 原先检查 `via["metric"]=="inner_product"/"ip"` 只 tracing::info 不做路由——
        // 操作者看到 "MIPS path available" 误以为生效，实际路由由 store.config().metric
        // 在 execute_search_dispatch 内决定（见 search_ops_helpers.rs "mips"/DistanceMetric）。
        // 如需请求级度量覆盖，应显式实现 store 配置切换；当前删除以免误导。

        // H4/M5: 算法选择提取为独立函数（消除主函数过长 + 算法路由分支过多）
        let algorithm = select_search_algorithm(
            user_algo,
            query.len(),
            k,
            effective_filters.len(),
            store.len(),
            self.workload_tuner(),
        );

        // VT1: 测量搜索阶段真实耗时（含路由、过滤、候选筛选），用于 RL 反馈
        let search_start = Instant::now();
        // H4/M5: 搜索执行分发提取为独立函数
        let results = execute_search_dispatch(
            &mut store,
            &algorithm,
            query,
            k,
            &effective_filters,
            expansion,
            metric,
        );

        // 推理 3: 搜索结果重排序（在线学习权重，params.rerank_enabled 控制是否启用）
        let ranked_results: Vec<(VectorId, f32)> = if params.rerank_enabled && !results.is_empty() {
            let raw: Vec<(VectorId, f32)> = results.iter().map(|r| (r.id, r.score)).collect();
            let features_map = std::collections::HashMap::new();
            // 独立短写锁（try_write）；锁争用（其他请求正在推理/学习）时
            // 立即退回距离序，不在锁上排队——不影响正确性，仅丢失自适应重排
            match self.transql_engine().try_write() {
                Ok(mut t) => t.rerank(&raw, &features_map),
                Err(_) => raw,
            }
        } else {
            results.iter().map(|r| (r.id, r.score)).collect()
        };

        // 对外契约守卫：top-k 输出按相似度降序（spec §2.2 语义）。
        // TransQL rerank 的探索噪声（在线学习冷启动期可能乱序）只允许
        // 影响内部反馈，不允许破坏调用方对 top-1/顺序的依赖。
        let mut ranked_results = ranked_results;
        ranked_results.sort_by(|a, b| {
            b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal)
        });

        let mut data = build_search_results_raw(ranked_results, req.score_threshold, &store);

        // AI 原生：with_vector 精确回读 —— 从耐久行 system_values 取原向量逐位回带
        // （向量随行耐久落盘，重启重建后与该值完全一致；见 docs/design/vector-durability.md）。
        if req.with_vector {
            for row in data.iter_mut() {
                if let Some(id) = row.get("_id").and_then(|v| v.as_i64()) {
                    if let Ok(Some(r)) = self.storage.get(&req.table, id) {
                        if let Some(CompactValue::Vector(v)) = r.system_values.get("$vector") {
                            row.insert(
                                "$vector".into(),
                                json!(v.iter().map(|x| *x as f64).collect::<Vec<f64>>()),
                            );
                        }
                    }
                }
            }
        }

        // RL 反馈：根据结果质量更新参数（recall 近似 = 有效结果数 / k）
        // M12 修复：用 results.len()（搜索阶段返回的原始候选数）计算 recall。
        // VT1: 用真实测量的搜索耗时替代之前 1000/reward 的近似值。
        // 性能快赢：RL 反馈纯学习更新，不影响本次查询结果 —— 改为 best-effort，
        // 锁争用时跳过（后续查询仍可学习），不阻塞热路径。
        let recall = (results.len() as f32 / k as f32).min(1.0);
        let latency_us = search_start.elapsed().as_micros() as u64;
        if let Ok(mut t) = self.transql_engine().try_write() {
            // A17: 传入真实的 dim/k/total_vectors/has_filter/filter_count
            t.feedback_params(
                intent,
                recall,
                crate::storage::vector::transql::inference::QueryFeedback {
                    dim: query.len(),
                    k,
                    total_vectors: store.len(),
                    has_filter: !effective_filters.is_empty(),
                    filter_count: effective_filters.len(),
                    latency_us,
                },
            );
        }

        // F2: VCache 阈值反馈 — recall > 0.8 表示结果质量好，降低阈值（更宽松）
        let _ = store.feedback_cache(recall > 0.8);

        // A78: 在分页前记录 total（分页后不应改变总匹配数）
        let total = data.len() as u64;

        // 分页处理
        if let Some(ref pag) = req.pagination {
            let offset = pag.offset as usize;
            let limit = pag.limit as usize;
            match data.get(offset..) {
                Some(page) => {
                    data = page.to_vec();
                    data.truncate(limit);
                }
                None => data.clear(),
            }
        }

        Ok(DsqpResponse {
            status: "success".into(),
            data,
            total: Some(total),
            operation: "VectorSearch".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 构造向量存储的复合键
    pub(crate) fn vector_store_key(table: &str, field: Option<&str>) -> String {
        match field {
            None | Some("$vector") => table.to_string(),
            Some(f) => format!("{}::{}", table, f),
        }
    }
}

#[cfg(all(test, feature = "vector-search"))]
mod vector_search_guard_tests {
    use crate::protocol::operation::DsqpOperation;
    use crate::protocol::DsqpRequest;
    use crate::DsqpExecutor;
    use serde_json::json;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn executor() -> DsqpExecutor {
        let storage = Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        );
        let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
            crate::auth::rbac::RbacAuthorizer::new(Arc::new(
                crate::auth::rbac::RoleRegistry::default(),
            )),
        ));
        // 建表（搜索路径先验表存在）
        use pks_common::entity::{EntityDef, FieldDef, FieldType};
        use pks_common::storage_backend::StorageBackend;
        let entity = EntityDef {
            table_name: "vs".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        e.entity_graph.insert("vs".into(), entity.clone());
        let _ = e.storage.create_table(&entity);
        e
    }

    fn search_req(vector: Option<Vec<f32>>, top_k: Option<usize>) -> DsqpRequest {
        DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "vs".into(),
            via: HashMap::new(),
            data: json!({}),
            vector,
            top_k,
            ..Default::default()
        }
    }

    fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
    where
        F: FnOnce(&DsqpExecutor) -> T,
    {
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("root")),
            None,
            || f(e),
        )
    }

    #[test]
    fn missing_vector_rejected() {
        let e = executor();
        as_admin(&e, |e| {
            let err = e.execute(&search_req(None, None)).unwrap_err();
            assert!(err.to_string().contains("vector field"), "{err}");
        })
    }

    #[test]
    fn dim_over_4096_rejected_with_code() {
        // §10.3.3：4096 维上限 + VectorDimLimit 错误码
        let e = executor();
        as_admin(&e, |e| {
            let big = vec![0.0f32; 4097];
            let resp = e.execute(&search_req(Some(big), None)).unwrap();
            assert_eq!(resp.status, "error");
            assert_eq!(resp.error_code, Some(crate::protocol::DsqpErrorCode::VectorDimLimit));
            assert_eq!(resp.retryable, Some(false));
        })
    }

    #[test]
    fn dim_at_limit_passes_guard() {
        // 恰 4096 维过门（无 store → 后续路径空结果，不 panic 即锁）
        let e = executor();
        as_admin(&e, |e| {
            let v = vec![0.1f32; 4096];
            let r = e.execute(&search_req(Some(v), Some(3)));
            // 无表/无 store 的下游形态（错误或空结果）——锁守卫通过不 panic
            let _ = r;
        })
    }
}
