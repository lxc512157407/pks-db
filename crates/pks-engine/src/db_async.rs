use super::*;
impl PksDb {
    /// 异步执行 DSQP 请求（通过 spawn_blocking 避免阻塞 tokio 运行时）
    pub async fn execute_async(
        &self,
        request: DsqpRequest,
    ) -> PksResult<crate::protocol::DsqpResponse> {
        // 复用主执行器（self.executor）：避免每请求新建空执行器导致
        // plan_cache/gsi/metrics/vector_stores/text_indexes 等实例级状态跨请求丢失
        // （ENGINE-001）。所有可变状态已是 RwLock/Mutex，并发由锁保护。
        let executor = Arc::clone(&self.executor);
        // task-local 不随 spawn_blocking 传播（闭包跑在 blocking 线程池，无当前
        // task 上下文），闭包内 current() 会得 None——SQL→DSQP 直译路径的
        // 授权/RLS 将全部失明。spawn 前捕获快照，闭包内显式重建 scope
        // （含 AuthSnapshot，保持 SM9 freshness 语义）。
        let (principal, auth) = crate::auth::principal_context::capture();
        tokio::task::spawn_blocking(move || {
            crate::auth::principal_context::scope_with_auth_sync(principal, auth, || {
                executor.execute(&request)
            })
        })
        .await
            .unwrap_or_else(|e| {
                Err(crate::error::PksError::DatabaseError(
                    pks_common::i18n::msg("async execution failed: {0}", &[&e.to_string()]),
                ))
            })
    }

    /// 异步批量执行（每个请求独立 spawn_blocking，真正并行）
    pub async fn execute_batch_async(
        &self,
        requests: Vec<DsqpRequest>,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let mut join_set = JoinSet::new();
        let total = requests.len();

        for (idx, req) in requests.into_iter().enumerate() {
            // 工作项3：复用主执行器，消除每请求新建空执行器导致的实例级状态丢失
            let executor = Arc::clone(&self.executor);
            // 同 execute_async：task-local 不随 spawn_blocking 传播，捕获快照重建
            // scope，保证批量路径的授权/RLS 与 HTTP 边界身份一致。
            let (principal, auth) = crate::auth::principal_context::capture();
            join_set.spawn_blocking(move || {
                // F12: 用 catch_unwind 捕获执行体 panic，保证失败项仍携带原始 idx。
                // 原实现若闭包 panic，JoinSet 返回 JoinError 会丢失 idx，
                // collect_batch_results 只能用 expected（=总数）作索引 →
                // 多失败项同索引，排序后丢结果、整体顺序错乱。
                let op_str = req.operation.to_string();
                let table_str = req.table.clone();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::auth::principal_context::scope_with_auth_sync(
                        principal.clone(),
                        auth.clone(),
                        || executor.execute(&req),
                    )
                }));
                let resp = match result {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => Self::error_response(&req, e),
                    Err(panic_payload) => {
                        // panic 后用预先克隆的 op/table 构造错误响应（req 在闭包内被借用）。
                        let msg = panic_payload
                            .downcast_ref::<&'static str>()
                            .copied()
                            .map(String::from)
                            .or_else(|| panic_payload.downcast_ref::<String>().cloned())
                            .unwrap_or_else(|| "unknown panic".to_string());
                        tracing::error!(
                            idx,
                            op = %op_str,
                            table = %table_str,
                            panic = %msg,
                            "F12: batch task panicked, converted to error response with original idx"
                        );
                        crate::protocol::DsqpResponse {
                            status: "error".into(),
                            data: vec![],
                            total: None,
                            operation: op_str,
                            table: table_str,
                            error: Some(format!("task panicked: {}", msg)),
                            error_code: None,
                            ..Default::default()
                        }
                    }
                };
                (idx, resp)
            });
        }

        Self::collect_batch_results(&mut join_set, total).await
    }

    /// 构建错误响应
    fn error_response(
        req: &DsqpRequest,
        e: crate::error::PksError,
    ) -> crate::protocol::DsqpResponse {
        crate::protocol::DsqpResponse {
            status: "error".into(),
            data: vec![],
            total: None,
            operation: req.operation.to_string(),
            table: req.table.clone(),
            error: Some(e.to_string()),
            error_code: None,
            ..Default::default()
        }
    }

    /// 收集批量执行结果（按原始索引排序，记录 JoinError 而非静默丢弃）
    ///
    /// F12: 任务 panic 已在 spawn_blocking 闭包内被 catch_unwind 转为带 idx 的错误响应，
    /// 故此处的 Err(JoinError) 分支仅在运行时取消（如 shutdown）时触发——此时任务未执行、
    /// idx 不可恢复，只能以 expected（=总数）作占位索引排到末尾。
    async fn collect_batch_results(
        join_set: &mut JoinSet<(usize, crate::protocol::DsqpResponse)>,
        expected: usize,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let mut indexed: Vec<(usize, crate::protocol::DsqpResponse)> = Vec::with_capacity(expected);

        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(r) => indexed.push(r),
                Err(e) => {
                    tracing::error!(error = %e, "batch task cancelled by runtime (panic already captured upstream)");
                    indexed.push((
                        expected,
                        crate::protocol::DsqpResponse {
                            status: "error".into(),
                            data: vec![],
                            total: None,
                            operation: "unknown".into(),
                            table: String::new(),
                            error: Some(format!("task execution error: {}", e)),
                            error_code: None,
                            ..Default::default()
                        },
                    ));
                }
            }
        }

        indexed.sort_by_key(|(idx, _)| *idx);
        indexed.into_iter().map(|(_, resp)| resp).collect()
    }

    /// 异步批量事务（原子性保证，全成功则提交，任一失败则回滚）
    pub async fn execute_batch_transaction_async(
        &self,
        batch: crate::protocol::DsqpBatchTransaction,
    ) -> PksResult<Vec<crate::protocol::DsqpResponse>> {
        // 工作项3：复用主执行器（含完整事务/saga 状态）
        let executor = Arc::clone(&self.executor);
        // 同 execute_async：task-local 不随 spawn_blocking 传播，捕获快照重建
        // scope，保证显式事务路径的授权/RLS 与 HTTP 边界身份一致（此前漏了
        // 这对捕获/重建，已认证用户的显式事务被闸门当匿名拒绝——
        // advanced_integration_tests::test_transaction_commit_integrity 抓到）。
        let (principal, auth) = crate::auth::principal_context::capture();
        tokio::task::spawn_blocking(move || {
            crate::auth::principal_context::scope_with_auth_sync(principal, auth, || {
                executor.execute_batch_transaction(&batch)
            })
        })
        .await
        .unwrap_or_else(|e| {
            Err(crate::error::PksError::DatabaseError(
                pks_common::i18n::msg("async transaction execution failed: {0}", &[&e.to_string()]),
            ))
        })
    }
}
