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
        let sql_policy_registry = Arc::new(crate::auth::SqlPolicyRegistry::new());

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
                &sql_policy_registry,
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
            Some(Arc::clone(&sql_policy_registry)),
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
            Some(Arc::clone(&sql_policy_registry)),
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
        // BATCH-128 装配：`[storage].auto_ttl` 开 ⇒ build 末起热区 TTL 冷区收敛
        // 后台线程（语义 = 过期 key 旋转冷区，非删行；见 AutoTtlConfig 文档）。
        // 同样只对持久实例有意义、默认关零行为变更。
        Self::start_auto_ttl_if_enabled(&db);
        // plan61 §三.2 装配：`[backup].auto_backup_enabled` 开 ⇒ build 末起
        // 定时备份线程（只持久实例有意义——内存实例备份无意义）。放 recover
        // 之后：首轮备份须含恢复的数据。
        Self::start_auto_backup_if_enabled(&db);
        // plan64 装配：`[snapshot].enabled` 开 ⇒ build 末起周期快照线程
        // （只持久实例有意义）。放 recover 之后：首轮快照须含恢复的表。
        Self::start_auto_snapshot_if_enabled(&db);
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

    /// BATCH-128：按 `[storage].auto_ttl` 装配热区 TTL 冷区收敛调度器。
    ///
    /// 同 start_auto_compaction_if_enabled 纪律：读 config_holder 当前生效配置，
    /// **默认关 ⇒ 零行为变更**；非 PaxBackend 跳过；线程 Weak upgrade，
    /// db 释放后自动退出。
    fn start_auto_ttl_if_enabled(db: &PksDb) {
        let cfg = db.config_holder.load();
        let section = &cfg.storage.auto_ttl;
        if !section.enabled {
            return;
        }
        let Some(pax) = db
            .storage
            .as_any()
            .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
        else {
            tracing::debug!("auto_ttl enabled but engine is not PaxBackend; skipping");
            return;
        };
        let interval = std::time::Duration::from_secs(section.interval_secs.max(1));
        pax.start_ttl_scanner(Arc::clone(&db.storage), interval);
        tracing::info!(
            interval_secs = section.interval_secs,
            "auto TTL-rotate scheduler started ([storage].auto_ttl)"
        );
    }

    /// plan61 §三.2：按 `[backup].auto_backup_enabled` 装配定时备份线程。
    ///
    /// 读 config_holder 当前生效配置；**默认关 ⇒ 零行为变更**（与
    /// auto_compaction 同纪律）。每 `backup_interval_hours` 调 `PksDb::backup`
    /// 落 `backup_dir/<YYYYMMDD-HHMMSS>/`；每轮备份后清理超过
    /// `backup_retention_days` 的旧备份目录（按目录名时间戳判龄，0 = 不清）。
    /// db 释放后线程自动退出（Weak upgrade 失败即 return）。
    fn start_auto_backup_if_enabled(db: &PksDb) {
        let cfg = db.config_holder.load();
        let section = &cfg.backup;
        if !section.auto_backup_enabled {
            return;
        }
        let interval = std::time::Duration::from_secs(section.backup_interval_hours.max(1) * 3600);
        let backup_dir = section.backup_dir.clone();
        let retention_days = section.backup_retention_days;
        let weak = Arc::downgrade(&db.executor);
        let spawned = std::thread::Builder::new()
            .name("pks-auto-backup".into())
            .spawn(move || loop {
                std::thread::sleep(interval);
                let Some(executor) = weak.upgrade() else {
                    tracing::debug!("PksDb released, auto-backup thread exiting");
                    return;
                };
                // 本轮快照目录：backup_dir/<unix_secs>/——纯 std 口径（engine
                // 不依赖 chrono），目录名即备份龄判据（字典序=时间序）
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                if stamp == 0 {
                    tracing::warn!("clock before UNIX_EPOCH, skipping this backup round");
                    continue;
                }
                let dest = std::path::Path::new(&backup_dir).join(stamp.to_string());
                // backup 的实现 = executor.execute(DsqpRequest{Backup})（db_backup.rs
                // 同款）——PksDb 是裸值 builder 产物无从 Weak，线程持 executor
                // 弱引用（executor 是 PksDb 最后释放的字段之一，Drop 顺序保证
                // 线程不再触发新备份后 PksDb 才完全释放）。
                let request = crate::protocol::DsqpRequest {
                    operation: crate::protocol::DsqpOperation::Backup,
                    backup_path: Some(dest.to_string_lossy().into_owned()),
                    ..Default::default()
                };
                match executor.execute(&request) {
                    Ok(_) => tracing::info!(
                        dest = %dest.display(),
                        "auto-backup completed ([backup].auto_backup_enabled)"
                    ),
                    Err(e) => tracing::warn!(
                        error = %e,
                        "auto-backup failed, will retry next round"
                    ),
                }
                // 保留期清理：超龄目录删除（判据=目录名 unix 秒 < cutoff）
                if retention_days > 0 {
                    if let Err(e) = cleanup_expired_backups(&backup_dir, retention_days) {
                        tracing::warn!(error = %e, "auto-backup retention cleanup failed");
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "auto-backup thread spawn failed (memory/thread exhaustion?), scheduled backup unavailable");
        }
    }

    /// plan64：按 `[snapshot]` 段装配周期快照线程（backup 调度器同款纪律：
    /// 默认关 ⇒ 零行为变更；Weak upgrade 自动退出）。每 `interval_secs` 对
    /// 全库采集一代（匿名），随后按 `retention` 裁各表匿名代链。
    fn start_auto_snapshot_if_enabled(db: &PksDb) {
        let cfg = db.config_holder.load();
        let section = &cfg.snapshot;
        if !section.enabled {
            return;
        }
        if !db
            .storage
            .as_any()
            .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
            .is_some()
        {
            tracing::debug!("auto_snapshot enabled but engine is not PaxBackend; skipping");
            return;
        }
        // 线程持 storage 整弧（PaxBackend 无 Weak 面；db 释放后线程成为唯一
        // 持有者，下一轮对空表集 no-op，进程退出时回收——与 backup 持
        // executor 弱引用的差异已在此注释声明，见上方函数 doc）。
        let storage: Arc<dyn crate::storage::pks_backend::StorageBackend> =
            db.storage_handle().clone();
        let interval = std::time::Duration::from_secs(section.interval_secs.max(1));
        let retention = section.retention;
        let spawned = std::thread::Builder::new()
            .name("pks-auto-snapshot".into())
            .spawn(move || loop {
                std::thread::sleep(interval);
                let Some(pax) = storage
                    .as_any()
                    .downcast_ref::<crate::storage::pax_backend::PaxBackend>()
                else {
                    return;
                };
                match pax.snapshot_all_tables() {
                    Ok(gens) => {
                        let tables: usize = gens.len();
                        tracing::info!(tables, "auto-snapshot generation collected ([snapshot].enabled)");
                        if retention > 0 {
                            for (table, _) in gens {
                                if let Err(e) = pax.enforce_snapshot_retention(&table, retention) {
                                    tracing::warn!(table = %table, error = %e, "snapshot retention trim failed");
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "auto-snapshot failed, will retry next round")
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "auto-snapshot thread spawn failed (memory/thread exhaustion?), scheduled snapshots unavailable");
        }
    }
}

/// 清理超过保留天数的备份目录（目录名须为本调度器写入的 unix 秒格式——
/// 非数字命名的目录**不动**：可能是用户手工放的文件，误删不可逆）。
pub(crate) fn cleanup_expired_backups(root: &str, retention_days: u64) -> std::io::Result<()> {
    let cutoff = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs().saturating_sub(retention_days * 86400))
        .unwrap_or(0);
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        // 只删纯数字名目录（本调度器命名格式），且龄超保留期
        if let Ok(dir_stamp) = name.parse::<u64>() {
            if dir_stamp < cutoff {
                if let Err(e) = std::fs::remove_dir_all(entry.path()) {
                    tracing::warn!(dir = %name, error = %e, "failed to remove expired backup dir");
                } else {
                    tracing::info!(dir = %name, "expired backup removed (retention {}d)", retention_days);
                }
            }
        }
    }
    Ok(())
}
