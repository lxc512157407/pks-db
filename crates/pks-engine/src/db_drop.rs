use super::*;
impl Drop for PksDb {
    fn drop(&mut self) {
        // B56: flush 失败必须记录日志，防止运维无法感知静默丢数据
        if let Err(e) = self.flush() {
            tracing::error!(error = %e, "B56: PksDb drop flush failed, data may be lost");
        }
        // S-3 修复：关闭实例级TTL worker（B46：显式关闭后台线程）
        // GC worker / WAL 由 storage 内部管理，Arc 归零时自然 Drop
        self.ttl_manager.shutdown();
    }
}

// ─── 统一钩子 registry 构造（builder 与 open_with_config 共用） ──────────

/// 构造统一钩子 registry（前置链：权限→归属→新鲜度→审计→访问记录；附热区/值审计/CDC）。
/// distributed 关闭时适配器模块不编译，返回 None。
///
/// F1 修复提取为引擎层自由函数：PksDbBuilder.build 与 PksDb::open_with_config
/// 两条生产装配路径共用同一份钩子链（此前 open_with_config 建 hook_registry
/// 传 None——闸门对 config 打开的库静默失效，47c1fd78〔sha 验伪 2026-09-18〕 拆线遗留的另一半）。
pub(crate) fn build_hook_registry(
    audit_manager: &Arc<crate::protocol::audit_log::AuditLogManager>,
    final_storage: &Arc<dyn StorageBackend>,
    role_registry: &Arc<crate::auth::RoleRegistry>,
    sql_policy_registry: &Arc<crate::auth::SqlPolicyRegistry>,
    #[cfg(feature = "distributed")]
    cdc_manager: Option<&Arc<crate::distributed::cdc::DistributedCdcManager>>,
) -> Option<Arc<crate::hooks::HookRegistry>> {
    // distributed 关闭时适配器模块不编译（adapters/ 模块依赖
    // distributed::wal_hook::WalReplicationHook 等 distributed 内部件），钩子注册跳过。
    // （AckLevel 已下沉 pks_common::types，不再是此处 cfg 的原因——Plan34 破环#10。）
    #[cfg(not(feature = "distributed"))]
    {
        // 避免 unused 警告（参数仅在 distributed 路径引用）
        let _ = (audit_manager, final_storage, role_registry, sql_policy_registry);
        None
    }
    #[cfg(feature = "distributed")]
    {
        use crate::auth::{AuditLogManagerLogger, WriteLogger};
        use crate::hooks::adapters::{
            AccessLogHook, AuditLeaderHook, AuditNodeHook, AuthzHook, FreshnessHook,
            IntentDefenseHook, OwnershipGateHook, RlsHook, StorageRowOwnerResolver,
        };
        let attached = audit_manager.clone();
        let logger: Arc<dyn WriteLogger> = Arc::new(AuditLogManagerLogger::new(attached.clone()));
        // 前置链顺序：权限（拒绝未授权）→ 归属（默认行级安全）→ 新鲜度（SM9 会话
        //   敏感操作窗口）→ 审计 → 访问记录。
        //   权限拒绝比新鲜度陈旧更优先短路，避免向未授权主体泄露新鲜度状态。
        //   F1：AuthzHook 与 executor.authorize 共享同一 RoleRegistry 的
        //   RbacAuthorizer（单一权限事实源；此前 DenyAllAuthorizer 占位与
        //   executor 的 PUBLIC-allow 语义互相矛盾——匿名嵌入式写在 authorize
        //   放行后会被钩子二次拒绝）。
        //   FreshnessHook 无 task-local AuthSnapshot 时直接放行（API Key/嵌入式）。
        //   OwnershipGateHook：schema 有归属列的表在 WAL 前按行 owner 强制
        //   （Insert=新行放行+覆盖写校验 / Update-Delete=现有行匹配；
        //   off 档/内部表/超管 O(1) 跳过——决策见 owner_stamp::owner_read_decision）。
        let ownership = OwnershipGateHook::new(
            Arc::new(StorageRowOwnerResolver::new(Arc::clone(final_storage))),
            Arc::new({
                let s = Arc::clone(final_storage);
                move |table: &str| s.table_has_field(table, crate::auth::OWNER_FIELD)
            }),
        );
        let mut reg = crate::hooks::HookRegistry::new()
            .with(Arc::new(AuthzHook::new(Arc::new(
                crate::auth::rbac::RbacAuthorizer::new(Arc::clone(role_registry)),
            ))))
            .with(Arc::new(RlsHook::with_sql_policies(
                Arc::new(StorageRowOwnerResolver::new(Arc::clone(final_storage))),
                // 构造期静态策略 AllowAll：表无 SQL 策略时零成本放行（既有行为）；
                // CREATE POLICY 落注册表后当表即时切换为策略判定。
                Arc::new(crate::hooks::adapters::RlsPolicy::AllowAll),
                Arc::clone(sql_policy_registry),
            )))
            .with(Arc::new(ownership))
            .with(Arc::new(FreshnessHook::new()))
            .with(Arc::new(AuditLeaderHook::new(vec![Arc::clone(&logger)])))
            .with(Arc::new(AuditNodeHook::new(vec![Arc::clone(&logger)])))
            .with(Arc::new(AccessLogHook::new(attached.clone())))
            // v1.6 S5：意图防线（enforce 档表缺放行戳直写拦截）。
            // 放链尾：权限/归属/新鲜度拒绝优先暴露。戳由 dispatch 意图闸门
            // 通过后同线程盖章（executor → leader_dml → run_before_gate 直调链），
            // SQL 直写/内部写入绕闸场景缺戳即拦（fail-closed）。
            .with(Arc::new(IntentDefenseHook::new(Arc::clone(final_storage))));
        reg = inject_value_hot_hooks(reg, &attached, final_storage);
        // plan24 P0b：JWT/OAuth 认证钩子——auth-oauth feature 门控（编译期
        // 关闭 = 不存在）。运行时默认也沉默（未配 JWKS 时
        // authenticate_credential 返回 None = oauth 面不介入既有认证链）。
        #[cfg(feature = "auth-oauth")]
        {
            use crate::hooks::adapters::JwtAuthHook;
            reg = reg.with(Arc::new(JwtAuthHook::new()));
        }
        // D9: CDC 钩子——cdc_enabled 时注册，复用 capture_old_new 投递真实 after 载荷。
        // 统一走 PksHook 管道，替代原 WAL 转换旁路（after 恒空的问题）。
        if let Some(cdc) = cdc_manager {
            use crate::hooks::adapters::CdcHook;
            reg = reg.with(Arc::new(CdcHook::new(
                Arc::clone(cdc),
                Arc::clone(final_storage),
            )));
        }
        // plan31 3.2：告警 webhook 钩子——PKS_ALERT_WEBHOOK_URL 设置即安装
        //（未设 = 不存在，插件语义）。阈值/窗口/冷却可选覆盖（_THRESHOLD/_WINDOW/
        // _COOLDOWN 秒），默认 10 次/60s 窗口/300s 冷却。
        if let Ok(url) = std::env::var("PKS_ALERT_WEBHOOK_URL")
            && !url.is_empty()
        {
            use crate::hooks::adapters::{AlertWebhookConfig, AlertWebhookHook};
            let cfg = AlertWebhookConfig {
                url,
                threshold: std::env::var("PKS_ALERT_WEBHOOK_THRESHOLD")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(10),
                window_secs: std::env::var("PKS_ALERT_WEBHOOK_WINDOW_SECS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(60),
                cooldown_secs: std::env::var("PKS_ALERT_WEBHOOK_COOLDOWN_SECS")
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(300),
            };
            tracing::info!(
                threshold = cfg.threshold,
                window_secs = cfg.window_secs,
                cooldown_secs = cfg.cooldown_secs,
                "alert webhook hook installed"
            );
            reg = reg.with(Arc::new(AlertWebhookHook::new(cfg)));
        }
        Some(Arc::new(reg))
    }
}

/// build_hook_registry 辅助：注入热区 + 值审计钩子（crypto-gm 与否顺序略异，原行为保持）。
#[cfg(feature = "distributed")]
fn inject_value_hot_hooks(
    mut reg: crate::hooks::HookRegistry,
    attached: &Arc<crate::protocol::audit_log::AuditLogManager>,
    final_storage: &Arc<dyn StorageBackend>,
) -> crate::hooks::HookRegistry {
    // 热区注册钩子：从 PaxBackend 取 shared_hot_region 句柄（非 PaxBackend 跳过）
    #[cfg(feature = "crypto-gm")]
    {
        if let Some(pax) = final_storage
            .as_any()
            .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
        {
            use crate::hooks::adapters::HotRegionHook;
            reg = reg.with(Arc::new(HotRegionHook::new(pax.shared_hot_region())));
        }
        use crate::hooks::adapters::AuditValueHook;
        reg = reg.with(Arc::new(AuditValueHook::new(
            attached.clone(),
            Arc::clone(final_storage),
        )));
    }
    #[cfg(not(feature = "crypto-gm"))]
    {
        use crate::hooks::adapters::AuditValueHook;
        reg = reg.with(Arc::new(AuditValueHook::new(
            attached.clone(),
            Arc::clone(final_storage),
        )));
        if let Some(pax) = final_storage
            .as_any()
            .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
        {
            use crate::hooks::adapters::HotRegionHook;
            reg = reg.with(Arc::new(HotRegionHook::new(pax.shared_hot_region())));
        }
    }
    reg
}

