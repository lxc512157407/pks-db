use super::*;
/// Admin API 的 feature-gated 扩展端点（rate-limited 国密 + datafusion/object-store 端点）。
///
/// 拆出以控制 [`route_admin_api`] 的认知复杂度。这些端点要么需要 rate-limit，要么由
/// 非 default 的 feature 门控（default 构建下本函数体几乎为空）。`method`/`path`
/// 由 `req` 在函数内重新派生（避免借用在跨 await 点存活）。
pub(crate) async fn route_admin_api_ext<B>(
    req: Request<B>,
    server: &McpServer,
    limiter: &RateLimiter,
    client_addr: &str,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    // 国密 SM3/SM4/SM2（crypto-gm 开启才编译；需 rate-limit）
    #[cfg(feature = "crypto-gm")]
    {
        let method = req.method().clone();
        let path = req.uri().path();
        match (method.as_str(), path) {
            ("POST", "/api/crypto/sm3") => {
                return rate_limited_or(limiter, client_addr, || admin::crypto::handle_sm3(req))
                    .await;
            }
            ("POST", "/api/crypto/sm4") => {
                return rate_limited_or(limiter, client_addr, || admin::crypto::handle_sm4(req))
                    .await;
            }
            ("POST", "/api/crypto/sm2") => {
                return rate_limited_or(limiter, client_addr, || admin::crypto::handle_sm2(req))
                    .await;
            }
            _ => {}
        }
    }
    // 非 crypto 的 feature-gated 端点
    route_admin_api_feature_gated(req, server, limiter, client_addr).await
}

/// rate-limit 门控的异步端点：先检查限流（未过返回 429），通过则执行 `f`。
pub(crate) async fn rate_limited_or<F, Fut>(
    limiter: &RateLimiter,
    client_addr: &str,
    f: F,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<Response<Full<Bytes>>, hyper::Error>>,
{
    if !limiter.check(client_addr) {
        return Ok(rate_limited_response());
    }
    f().await
}

/// datafusion-integration / object-store 门控的 `/api/*` 端点。
///
/// 单独成函数：default 构建下整个函数体被 cfg 清空（仅剩 fallback），不贡献复杂度。
pub(crate) async fn route_admin_api_feature_gated<B>(
    req: Request<B>,
    server: &McpServer,
    limiter: &RateLimiter,
    client_addr: &str,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    // rate-limit 仅对写/计算密集端点施加（限流检查在各自分支内）
    let _ = limiter;
    let _ = client_addr;
    // default 构建下所有用到 server 的分支被 cfg 清空，防 unused 警告
    #[cfg(not(feature = "datafusion-integration"))]
    let _ = server;
    let method = req.method();
    let path = req.uri().path();
    match (method.as_str(), path) {
        // ============================================
        // 数据导入（Phase 2-3，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/import/upload") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_import_upload(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/import/preview") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_import_preview(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/import/execute") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_import_execute(req, server).await
        }
        // 数据导出（Phase 2，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/export/table") => admin::export::handle_export_table(req, server).await,
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/export/query") => admin::export::handle_export_query(req, server).await,
        // ============================================
        // 迁移后验证 / 执行 / 回滚（Plan3，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/verify") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::migration::handle_migration_verify(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/execute") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::migration::handle_migration_execute(req, server).await
        }
        // 迁移调度规则 API（Plan3 七，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/schedules") => {
            admin::migration::handle_schedule_create(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/migration/schedules") => {
            admin::migration::handle_schedule_list(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("DELETE", "/api/migration/schedules") => {
            admin::migration::handle_schedule_delete(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("PUT", "/api/migration/schedules") => {
            admin::migration::handle_schedule_update(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/schedules/trigger") => {
            admin::migration::handle_schedule_trigger(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/migration/versions") => {
            admin::migration::handle_versions_list(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/versions/rollback") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::migration::handle_version_rollback(req, server).await
        }
        // ============================================
        // 冷层块备份 API（需 object-store feature）
        // 存储分层统计/连接测试（Dashboard StorageTier 页，需 object-store feature）
        #[cfg(feature = "object-store")]
        ("GET", "/api/storage/stats") => admin::storage::handle_storage_stats(server),
        #[cfg(feature = "object-store")]
        ("POST", "/api/storage/test") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::storage::handle_storage_test(req, server).await
        }
        #[cfg(feature = "object-store")]
        ("POST", "/api/backup/table") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::backup::handle_backup_table(req, server).await
        }
        #[cfg(feature = "object-store")]
        ("POST", "/api/backup/all") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::backup::handle_backup_all(req, server).await
        }
        #[cfg(feature = "object-store")]
        ("POST", "/api/restore/table") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::backup::handle_restore_table(req, server).await
        }
        // ============================================
        // 联邦查询 / 本地化 API（Phase 3）
        // admin::import 模块门控 datafusion-integration（依赖 DataFusion 外部表），
        // 故这 4 个路由与模块 cfg 对齐；单独开 sql-compat 时这些端点不编译。
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/localize") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_localize(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/copy") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_copy(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/query") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_query(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/foreign/stats") => admin::import::handle_foreign_stats(req, server).await,
        // 外部数据源注册/注销/测试/更新（Phase 3-4 增强）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/register") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_register(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/unregister") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_unregister(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/foreign/test") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_test(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("PUT", "/api/foreign/register") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_foreign_update(req, server).await
        }
        // ============================================
        // 映射模板 API（Phase 2-5，需 datafusion-integration feature）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/mapping/templates/save") => {
            admin::import::handle_template_save(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/mapping/templates") => admin::import::handle_template_list(req, server).await,
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/mapping/templates/load") => {
            admin::import::handle_template_load(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("DELETE", "/api/mapping/templates/delete") => {
            admin::import::handle_template_delete(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/mapping/templates/use") => {
            admin::import::handle_template_use(req, server).await
        }
        // 迁移任务管理（Plan3 五）
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/tasks/create") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_task_create(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/migration/tasks") => admin::import::handle_task_list(req, server).await,
        #[cfg(feature = "datafusion-integration")]
        ("GET", "/api/migration/tasks/detail") => {
            admin::import::handle_task_detail(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("POST", "/api/migration/tasks/status") => {
            if !limiter.check(client_addr) {
                return Ok(rate_limited_response());
            }
            admin::import::handle_task_status(req, server).await
        }
        #[cfg(feature = "datafusion-integration")]
        ("DELETE", "/api/migration/tasks/delete") => {
            admin::import::handle_task_delete(req, server).await
        }
        // 审计日志查询不依赖 datafusion（handler 已收编到 admin::audit，
        // 只读 audit_manager）——不随 datafusion-integration 门控，
        // 保证各部署形态下审计可见。
        ("GET", "/api/audit") => admin::audit::handle_audit_list(req, server).await,
        // 审计状态 + SM3 链校验（plan26 3.9）
        ("GET", "/api/audit/status") => admin::audit::handle_audit_status(server),
        ("POST", "/api/audit/verify") => admin::audit::handle_audit_verify(server),
        // ============================================
        _ => Ok(not_found_response()),
    }
}

