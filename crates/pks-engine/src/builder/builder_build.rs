use super::*;
impl PksDbBuilder {
    /// 构建 PksDb。
    /// 复杂度来自构建流程的串行装配步骤（配置加载 → 引擎回退 → 组件初始化）。
    #[allow(clippy::cognitive_complexity)]
    pub fn build(mut self) -> PksResult<PksDb> {
        // A-82-6: 若用户未显式设置 registry，尝试从数据目录的 pks.toml 加载 PluginConfig。
        // 同时（G1）解析 `[cluster]` 段：启用则注入 ClusterConfig，进入分布式路径。
        self.load_pks_toml_if_needed();
        // F2a 配套：默认引擎 pax，但 PluginConfig（pks.toml / with_plugin_config）可能
        // 禁用了 pax 插件（pax_enabled=false）。用户未显式 with_engine 时，按 registry
        // 实际注册情况回退到仍可用的引擎，保持"禁 bitcask 但留 pax（或反之）"配置可用。
        if !self.engine_explicit
            && !self.registry.has_engine(&self.engine)
            && self.registry.has_engine("bitcask")
        {
            tracing::warn!(
                engine = %self.engine,
                "default engine not registered, falling back to bitcask"
            );
            self.engine = "bitcask".to_string();
        }
        // Phase 3: 存算分离模式下使用空存储后端（所有读写通过 RemoteShardBackend 转发）
        #[cfg(feature = "distributed")]
        let local_storage: Arc<dyn StorageBackend> = if self.stateless_mode {
            Arc::new(crate::distributed::stateless_compute::EmptyStorageBackend)
        } else {
            self.create_storage()?
        };
        #[cfg(not(feature = "distributed"))]
        let local_storage = self.create_storage()?;

        // 冷层持久化后端注入。无 stateless（存算分离计算节点无本地存储）时：
        //   - 用户显式 with_block_persistence → 用之（分布式 SharedWal / 对象存储等）
        //   - 否则按 [storage].cold_tier 配置自动选择默认
        //   - 都未指定且本地有 path → LocalFileBlockPersistence（消除原 None 死路径）
        #[cfg(feature = "distributed")]
        let is_stateless = self.stateless_mode;
        #[cfg(not(feature = "distributed"))]
        let is_stateless = false;

        self.setup_block_persistence(is_stateless)?;

        self.inject_persistence_into_pax(&local_storage);

        // Phase 4: CXL 内存池化（包装存储后端）
        #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
        let local_storage: Arc<dyn StorageBackend> = if let Some(ref pool) = self.cxl_pool {
            Arc::new(crate::distributed::cxl_memory::RemoteMemoryBackend::new(
                local_storage,
                Arc::clone(pool),
            ))
        } else {
            local_storage
        };

        // 审计管理器：builder 创建后**立即 attach storage**（与 open_with_config
        // 同口径）——建 __audit_log 表 + 启动后台 writer 线程。旧实现只 new()
        // 不 attach，writer_tx=None 永久降级（record_* 只打 debug 日志不落表），
        // open_path/open_memory/builder 路径全部审计静默丢失（plan26 走查轮实锤）。
        // graph 用临时实例：attach 内的注册只为补 schema 可见性，from_components
        // 随后会注入真实 entity_graph（ensure_audit_log_table 幂等，双注册无害）。
        // attach 失败 fail-open：降级纯日志模式不阻断启动（与 open_with_config 一致）。
        let mut audit_manager = crate::protocol::audit_log::AuditLogManager::new();
        {
            let tmp_entity_graph = dashmap::DashMap::new();
            let tmp_relation_graph = Arc::new(crate::entity::RelationGraph::new());
            // P0-②（soak 双基线报告 §五）：enabled 开关接线——false 时不启动
            // writer（attach 换 no-writer 变体：表仍建保 schema 可见性，但
            // writer_tx=None，record_* 走既有"纯日志"降级路径，审计不占内存）。
            let retention_cfg = crate::protocol::audit_log::AuditLogManager::retention_from_config(&self.audit_config);
            let attach_result = if self.audit_config.enabled {
                audit_manager.attach_storage_with_retention(
                    Arc::clone(&local_storage),
                    &tmp_entity_graph,
                    &tmp_relation_graph,
                    retention_cfg,
                )
            } else {
                tracing::info!("audit disabled: schema only, writer not started");
                audit_manager.attach_storage_schema_only(
                    Arc::clone(&local_storage),
                    &tmp_entity_graph,
                    &tmp_relation_graph,
                )
            };
            if let Err(e) = attach_result {
                tracing::warn!(error = %e, "audit table init failed, degrading to log-only");
            }
        }
        let audit_manager = Arc::new(audit_manager);

        // P3-4：共享 RoleRegistry——executor 的 RbacAuthorizer、AuthzHook 的
        // RbacAuthorizer、state_machine 的 acl_change_hook 三方共用同一份实例
        // （ACL 变更经 Raft apply 后即时生效，无副本漂移）。F1 起提前构造。
        let role_registry = Arc::new(crate::auth::RoleRegistry::default());

        // 统一钩子体系：enable_unified_hooks 时构造 HookRegistry（入口层共享实例）。
        // F1 修复：构造提前到分布式 runtime 之前，同一实例注入三处消费点——
        // RemoteShardBackend（③闸门/单节点 after_wal，构造点注入）、executor
        // （dispatch 写路径闸门 + on_access）、PksDb.hook_registry（HTTP/mcp 访问
        // 记录② + StateMachine 节点钩子）。47c1fd78〔sha 验伪 2026-09-18〕 拆旧接线后三个 setter 无人调用，
        // 本行恢复"构造即注入"闭环。
        // 钩子内部持有 local_storage（原始引擎后端）：OwnershipGate/ValueAudit/CDC 的
        // old-value 读在 Leader 本地即可满足；HotRegionHook 的 PaxBackend downcast 若
        // 传 RemoteShardBackend 包装会静默失败（此前分布式形态热区钩子实际缺失）。
        let hook_registry: Option<Arc<crate::hooks::HookRegistry>> = if self.unified_hooks {
            super::build_hook_registry(
                &audit_manager,
                &local_storage,
                &role_registry,
                #[cfg(feature = "distributed")]
                self.cdc_manager.as_ref(),
            )
        } else {
            None
        };

        // ─── P0-4: 分布式模式接入 ──────────────────────────────────────────
        //
        // 层次关系（关键，避免死循环）：
        //   PksDb.storage = RemoteShardBackend
        //     ├─ local = 原始 storage（PaxBackend/BitcaskBackend）
        //     ├─ hook  → coordinator → state_machine.apply → 原始 storage
        //     └─ rpc   → 跨节点转发（Phase 1: PassthroughRpc）
        //
        // 用户 DML: RemoteShardBackend.insert_binary() → hook → coordinator → state_machine → 原始 storage
        // 用户读: RemoteShardBackend.get() → 原始 storage（读不需要复制）
        #[cfg(feature = "distributed")]
        let mut cluster_scaler: Option<Arc<crate::distributed::scaler::ClusterScaler>> = None;
        // 多用户形态标志（启动 linter 用）：在 cluster_config.take() 之前捕获，
        // 分布式集群部署或统一钩子链（C/S·云入口）都算。
        #[cfg(feature = "distributed")]
        let multi_user = self.unified_hooks || self.cluster_config.is_some();
        #[cfg(feature = "distributed")]
        let compute_rpc_addr = self
            .cluster_config
            .as_ref()
            .and_then(|config| config.nodes.iter().find(|n| n.id == config.local_id))
            .map(|node| node.rpc_addr);
        #[cfg(feature = "distributed")]
        let (runtime_opt, wrapped_storage): (
            Option<Arc<crate::distributed::runtime::DistributedRuntime>>,
            Arc<dyn StorageBackend>,
        ) = if let Some(cluster_config) = self.cluster_config.take() {
            self.build_distributed_runtime(
                cluster_config,
                &local_storage,
                &mut cluster_scaler,
                hook_registry.as_ref(),
            )?
        } else {
            (None, local_storage.clone())
        };

        #[cfg(not(feature = "distributed"))]
        let wrapped_storage: Arc<dyn StorageBackend> = local_storage;

        // Phase 3: 无状态计算节点模式 → 构造 StatelessComputeNode，其 storage_backend() 作 PksDb.storage
        #[cfg(feature = "distributed")]
        let compute_node: Option<
            Arc<crate::distributed::stateless_compute::StatelessComputeNode>,
        > = if self.stateless_mode {
            // 用 StatelessComputeNode 的 storage_backend()（RemoteShardBackend）覆盖 local_storage
            let node = self.build_compute_node(compute_rpc_addr);
            if node.is_some() {
                let _ = local_storage; // 原 EmptyStorageBackend 已在 node 内部重建
            }
            node
        } else {
            None
        };

        // stateless 模式：storage 取自 StatelessComputeNode.storage_backend()
        #[cfg(feature = "distributed")]
        let final_storage: Arc<dyn StorageBackend> = if let Some(ref cn) = compute_node {
            cn.storage_backend()
        } else {
            wrapped_storage
        };
        #[cfg(not(feature = "distributed"))]
        let final_storage = wrapped_storage;

        // 启动 linter：行级安全配置体检（owner/strict 档扫无归属列存量表；
        // off+多用户提示）。只记日志，不阻断启动。在 final_storage 被
        // from_components move 之前调用。
        // 多用户标志已在 cluster_config.take() 前捕获（见上方 multi_user）。
        #[cfg(not(feature = "distributed"))]
        let multi_user = self.unified_hooks;
        crate::auth::owner_stamp::lint_rls_storage(final_storage.as_ref(), multi_user);

        // D29：持久实例 build 即恢复——标志位须在 self.path move 进
        // from_components 之前捕获
        let is_persistent_build = self.path.is_some();
        #[cfg(feature = "distributed")]
        let mut db = PksDb::from_components(
            final_storage,
            self.registry,
            self.path,
            audit_manager.clone(),
            self.shared_wal,
            // cxl_pool：签名端 cfg=all(distributed, experimental-cxl)，调用端同门对齐
            #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
            self.cxl_pool,
            self.cdc_manager,
            cluster_scaler,
            compute_node,
            Some(Arc::clone(&role_registry)),
            hook_registry,
            self.admin_enabled,
        )?;
        #[cfg(not(feature = "distributed"))]
        let mut db = PksDb::from_components(
            final_storage,
            self.registry,
            self.path,
            audit_manager.clone(),
            Some(Arc::clone(&role_registry)),
            hook_registry,
            self.admin_enabled,
        )?;

        #[cfg(feature = "distributed")]
        Self::wire_distributed_post_build(&mut db, runtime_opt, &role_registry)?;

        // CR-2026-09-08-P21：用户注入的 PksConfig 在 from_components 之后
        // 原子替换进 config_holder（限流/TLS 等段在 serve_http 启动时读取）。
        if let Some(cfg) = self.pks_config.take() {
            db.config_holder.store(cfg);
        }

        Self::reload_identity_links(&db);
        // CR-2026-09-08-P14b：ensure_user_tables 传 **local** storage 而非
        // db.storage()（RemoteShardBackend 包装）——系统目录表的 ensure 是本节点
        // schema 初始化，build 期集群可能尚未就绪（其他节点 server 未起），
        // 走 Raft 多数派会 "未达多数派" 拒绝使 build 失败。ensure 幂等，
        // 各节点本地一致；用户/角色数据面仍经 Raft 复制。
        #[cfg(feature = "distributed")]
        Self::init_user_registry_at(&db, &role_registry, &local_storage);
        #[cfg(not(feature = "distributed"))]
        Self::init_user_registry(&db, &role_registry);

        // D29：持久实例 build 即恢复（entity_graph / storage 表注册 / AUTO_ID）。
        // 此前仅 open_path/open_path_lazy 包装 recover——builder 直连工厂的
        // 调用方重开后 schema 全丢（plan36 注释自认的坑，对 DSQP 面是数据丢失）。
        // 幂等：open_path 随后的显式 recover 重放无害（load insert 幂等 +
        // storage 已注册容忍 + auto_id 文件加载幂等）。
        if is_persistent_build {
            db.recover_from_disk()?;
        }

        // plan61 P0.3-① 装配：`[storage].auto_compaction` 开 ⇒ build 末起 PK
        // 压实后台线程（只持久实例有意义——内存实例无冷区块可压）。放 recover
        // 之后：首轮扫描须看得见恢复注册的表。downcast 非 PaxBackend
        // （bitcask 引擎/RemoteShard）⇒ 跳过（冷区块概念仅 PAX 有）。
        Self::start_auto_compaction_if_enabled(&db);
        Ok(db)
    }

    /// plan61 P0.3-①：按 `[storage].auto_compaction` 装配 PK compactor。
    ///
    /// 读 config_holder 当前生效配置（用户注入的 PksConfig 在此前已原子替换）；
    /// **默认关 ⇒ 零行为变更**（装配缺口的保守默认，opt-in 开门）。
    /// 线程自身带 Weak upgrade + 事务拒绝 + 忙等，db 释放后自动退出。
    fn start_auto_compaction_if_enabled(db: &PksDb) {
        let cfg = db.config_holder.load();
        let section = &cfg.storage.auto_compaction;
        if !section.enabled {
            return;
        }
        let Some(pax) = db
            .storage
            .as_any()
            .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
        else {
            tracing::debug!("auto_compaction enabled but engine is not PaxBackend; skipping");
            return;
        };
        let interval = std::time::Duration::from_secs(section.interval_secs.max(1));
        pax.start_pk_compactor(Arc::clone(&db.storage), interval, section.overlap_threshold);
        tracing::info!(
            interval_secs = section.interval_secs,
            overlap_threshold = section.overlap_threshold,
            "auto PK-compaction scheduler started ([storage].auto_compaction)"
        );
    }
}
