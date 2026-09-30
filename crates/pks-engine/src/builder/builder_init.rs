use super::*;
impl PksDbBuilder {
    /// build 辅助：用户目录初始化（plan31 2.1）——ensure 三张系统表
    /// （`__pks_users`/`__pks_credentials`/`__pks_roles`，首次部署自动建）、
    /// 权威加载进程级 UserRegistry、自定义角色回灌 RoleRegistry（修掉
    /// "自定义角色重启即丢"——此前 RoleRegistry 纯内存且无任何持久化）。
    /// 失败只降级用户认证面（per-user key/login 不可用，全局 API Key 不受影响），
    /// 不阻断启动。
    #[cfg(feature = "distributed")]
    pub(crate) fn init_user_registry_at(
        db: &PksDb,
        role_registry: &crate::auth::RoleRegistry,
        local_storage: &Arc<dyn StorageBackend>,
    ) {
        if let Err(e) = crate::auth::user_registry::ensure_user_tables(
            local_storage.as_ref(),
            &db.entity_graph(),
        ) {
            tracing::warn!(error = %e, "user tables ensure failed, user auth degraded to unavailable");
            return;
        }
        let reg = crate::auth::user_registry::global();
        // registry 后续读写仍挂 db.storage()（数据面走复制）；仅 ensure 落本地
        reg.attach_storage(db.storage());
        match reg.reload_from_storage() {
            Ok(n) => tracing::info!(users = n, "user registry loaded"),
            Err(e) => tracing::warn!(error = %e, "user registry startup load failed, per-user auth degraded"),
        }
        match crate::auth::user_registry::load_custom_roles_into(
            role_registry,
            db.storage().as_ref(),
        ) {
            Ok(n) if n > 0 => tracing::info!(roles = n, "custom roles restored"),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "custom roles load failed, builtin roles kept"),
        }
    }

    pub(crate) fn init_user_registry(db: &PksDb, role_registry: &crate::auth::RoleRegistry) {
        if let Err(e) = crate::auth::user_registry::ensure_user_tables(
            db.storage().as_ref(),
            &db.entity_graph(),
        ) {
            tracing::warn!(error = %e, "user tables ensure failed, user auth degraded to unavailable");
            return;
        }
        let reg = crate::auth::user_registry::global();
        reg.attach_storage(db.storage());
        match reg.reload_from_storage() {
            Ok(n) => tracing::info!(users = n, "user registry loaded"),
            Err(e) => tracing::warn!(error = %e, "user registry startup load failed, per-user auth degraded"),
        }
        match crate::auth::user_registry::load_custom_roles_into(
            role_registry,
            db.storage().as_ref(),
        ) {
            Ok(n) if n > 0 => tracing::info!(roles = n, "custom roles restored"),
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "custom roles restore failed"),
        }
    }

    /// build 辅助：P1a 身份组启动重载——从 `__pks_identity_links` 系统表
    /// 权威加载注册表（clear+load——同进程先后 build 多个 PksDb 时，前一实例
    /// 的映射不得泄入本实例）。表不存在 → 空注册表静默通过（首次部署，超管
    /// 首个 link_identity 时自动建表）。映射加载失败只降级组扩展（回到单元素
    /// 组 = v1 语义），不阻断启动。
    pub(crate) fn reload_identity_links(db: &PksDb) {
        let reg = crate::auth::identity_group::global_registry();
        if let Err(e) = reg.load_from_storage(db.storage().as_ref()) {
            tracing::warn!(error = %e, "identity_links startup load failed, group resolution degraded to singleton");
        }
        // plan38 S2：属性表（validity 时间窗等）在 load_from_storage 尾部已随行
        // 加载；此处显式容错再试一次幂等（links 表缺失场景下 attrs 也未加载）。
        if let Err(e) = reg.load_attrs_from_storage(db.storage().as_ref()) {
            tracing::warn!(error = %e, "identity_attrs startup load failed, delegation windows treated as always valid");
        }
    }

    /// build 辅助：把已注入的 block_persistence 接线到 PaxBackend（含补注入已存在表 + 冷块 GC）。
    pub(crate) fn inject_persistence_into_pax(&self, local_storage: &Arc<dyn StorageBackend>) {
        let Some(ref persistence) = self.block_persistence else {
            return;
        };
        let Some(pax_backend) = local_storage
            .as_any()
            .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
        else {
            return;
        };
        pax_backend.inject_block_persistence(Arc::clone(persistence));
        // 修复时序问题：open_path() 可能在 inject_block_persistence() 之前加载表，
        // 因此需要在此补注入所有已存在的表。
        pax_backend.inject_block_persistence_to_tables();

        // 冷块 GC：按 TieredConfig 自动启动后台清理线程
        let cfg = pax_backend.tiered_config();
        if cfg.cold_gc_enabled {
            let interval = std::time::Duration::from_secs(cfg.cold_gc_interval_secs);
            let retention = std::time::Duration::from_secs(cfg.cold_retention_days * 86400);
            pax_backend.start_cold_gc(Arc::clone(local_storage), interval, retention);
        }
    }

    /// build 辅助：from_components 后的分布式层后置接线（注入 runtime/钩子 registry/CDC/RoleRegistry）。
    #[cfg(feature = "distributed")]
    pub(crate) fn wire_distributed_post_build(
        db: &mut PksDb,
        runtime_opt: Option<Arc<crate::distributed::runtime::DistributedRuntime>>,
        role_registry: &Arc<crate::auth::RoleRegistry>,
    ) -> PksResult<()> {
        // 旧请求层 HookManager 已删除；审计钩子现由 hook_registry 内的
        // AuditLeaderHook/AuditNodeHook 直接持有 AuditLogManagerLogger（包装同一
        // audit_manager，from_components 内 attach storage 后即可写表），无需二次注入。
        db.distributed = runtime_opt;

        // ─── 统一钩子体系：把 PksDb.hook_registry 注入分布式层 ───────────────
        // registry 已在 from_components 前构造：RemoteShardBackend 在构造点注入
        // （build_remote_backend），executor 在 from_components 注入。此处仅补
        // StateMachine（节点前/后挂载点）。LocalSharedWal（多节点 after_wal 载体）
        // 当前无生产构造点，注入待其接线时补（J4 审核项）。
        if let (Some(reg), Some(rt)) = (&db.hook_registry, &db.distributed) {
            let sm = rt.coordinator.state_machine();
            if let Some(pks_sm) = sm
                .as_any()
                .downcast_ref::<crate::distributed::state_machine::PksDbStateMachine>()
            {
                pks_sm.set_apply_hook_registry(Arc::clone(reg));
            }
        }

        // ─── D9：CDC 接线——observer 注入 + peer observer 注册 ──────────────
        // 1. 把 executor 的 ObserverSystem 注入 cdc_manager（create_stream 读非空流 + CdcHook dispatch 目标）
        // 2. wire_cdc_peer_observers：原死代码（全仓库无调用方）→ build 后接线（peer observer 注册）
        if let Some(ref cdc) = db.cdc_manager {
            cdc.set_local_observer(Arc::clone(&db.executor.observers));
            if let Err(e) = db.wire_cdc_peer_observers() {
                tracing::warn!(error = %e, "D9: wire_cdc_peer_observers failed (non-fatal)");
            }
        }

        // P3-4：把共享 RoleRegistry 注入 state_machine（ACL 变更经 Raft apply 后即时生效）
        if let Some(ref rt) = db.distributed {
            let sm = rt.coordinator.state_machine();
            if let Some(pks_sm) = sm
                .as_any()
                .downcast_ref::<crate::distributed::state_machine::PksDbStateMachine>()
            {
                pks_sm.set_role_registry(Arc::clone(role_registry));
            }
        }

        // CR-2026-09-08-P15：把 PksDb 实例级 entity_graph 注入 state_machine——
        // DDL 复制 apply 端注册 schema（Follower 收到 CreateTable 复制后
        // executor/Select 才能发现该表，否则 "table not found"）。幂等 insert。
        // 同款 per-shard coordinator 也注入（Multi-Raft 各 shard 组的 DDL 条目
        // 路由到各自 coordinator，apply 端语义一致）。
        if let Some(ref rt) = db.distributed {
            let graph = Arc::clone(&db.entity_graph);
            let sm = rt.coordinator.state_machine();
            if let Some(pks_sm) = sm
                .as_any()
                .downcast_ref::<crate::distributed::state_machine::PksDbStateMachine>()
            {
                pks_sm.set_entity_graph(graph.clone());
            }
            for (_, shard_coord) in rt.shard_coordinators_snapshot() {
                let sm = shard_coord.state_machine();
                if let Some(pks_sm) = sm
                    .as_any()
                    .downcast_ref::<crate::distributed::state_machine::PksDbStateMachine>()
                {
                    pks_sm.set_entity_graph(graph.clone());
                }
            }
        }
        Ok(())
    }

    /// build 辅助：构造无状态计算节点（stateless 模式）。
    /// 缺 rpc/shard_router 时记 warn 并返回 None（回退非计算节点模式）。
    #[cfg(feature = "distributed")]
    pub(crate) fn build_compute_node(
        &mut self,
        rpc_addr: Option<std::net::SocketAddr>,
    ) -> Option<Arc<crate::distributed::stateless_compute::StatelessComputeNode>> {
        let (rpc, router) = match (self.rpc_client.take(), self.shard_router.take()) {
            (Some(rpc), Some(router)) => (rpc, router),
            _ => {
                tracing::warn!("stateless_mode=true without rpc/shard_router, falling back to non-compute mode");
                return None;
            }
        };
        let node_id = self.compute_node_id.unwrap_or_else(|| {
            self.cluster_config
                .as_ref()
                .map(|c| c.local_id)
                .unwrap_or(crate::distributed::types::NodeId(1))
        });
        // 计算节点用 SharedWal（如注入）做增量重放预热；无 SharedWal 时用本地 PalfWal 占位
        let wal = self.shared_wal.take().unwrap_or_else(|| {
            Arc::new(crate::distributed::shared_wal::PalfWal::new(
                node_id.0 as u32,
                true,
            ))
        });
        let mut node = crate::distributed::stateless_compute::StatelessComputeNode::new(
            node_id, wal, rpc, router,
        );
        if let Some(addr) = rpc_addr {
            node = node.with_rpc_addr(addr);
        }
        // Phase 1b: 按 builder 配置注入 ComputeNodeCache（capacity=0 时禁用）
        if self.compute_cache_capacity > 0 {
            node =
                node.with_compute_cache(crate::distributed::compute_cache::ComputeNodeCache::new(
                    self.compute_cache_capacity as u64,
                    self.compute_cache_ttl,
                ));
        }
        // Phase 1b: 注入本地缓存（如有）
        if let Some(ref cache) = self.compute_local_cache {
            node = node.with_local_cache(cache.clone());
        }
        // Phase 2a: 注入 ClusterScaler（如有）
        if let Some(ref scaler) = self.cluster_scaler {
            node = node.with_cluster_scaler(scaler.clone());
        }
        // 覆盖：stateless 模式下 wrapped_storage 应来自 compute_node
        Some(Arc::new(node))
    }
}
