use super::*;
impl PksDb {
    /// 使用指定配置打开持久化数据库
    ///
    /// 配置经校验后应用到存储后端，并加载已持久化的向量索引。
    /// 复杂度来自配置校验 + 引擎回退 + 存储初始化的串行步骤。
    #[allow(clippy::cognitive_complexity)]
    pub fn open_with_config(path: &std::path::Path, config: PksConfig) -> PksResult<Self> {
        config.validate()?;
        let registry = Arc::new(PluginRegistry::from_config_ext(&config.plugins));
        // F2a 修复：默认引擎从 "bitcask" 改为 "pax"。裸 BitcaskBackend 是纯行存形态
        // （永不旋转成列、无 GroupCommitWal），违反"存储只有 PAX 列存、bitcask 仅作
        // PaxBackend L0 行缓冲"的架构；PaxBackend::open_path 在同一目录打开 bitcask
        // 数据当 L0，存量数据目录天然迁移。
        // F2a 配套（与 builder.rs build() 的回退一致）：PluginConfig 可能禁用 pax
        // （pax_enabled=false）而留 bitcask——此时回退 bitcask，保持"禁 bitcask 留
        // pax（或反之）"配置可用；两者皆禁用时由 create_persistent_backend_by 报错。
        let engine_type = if registry.has_engine("pax") {
            "pax"
        } else if registry.has_engine("bitcask") {
            tracing::warn!("pax not registered (disabled in PluginConfig), open_with_config falls back to bitcask");
            "bitcask"
        } else {
            "pax"
        };
        let storage = registry.create_persistent_backend_by(engine_type, path)?;
        let entity_graph = Arc::new(dashmap::DashMap::new());
        let relation_graph = Arc::new(crate::entity::RelationGraph::new());
        // P4.R1：把 entity_graph 注入到 storage 后端，使其与 PksDb 共享同一份注册表
        storage.inject_entity_graph(Arc::clone(&entity_graph));
        // F6: 实例级 CacheManager，与 executor 共享同一份 Arc
        let cache_manager = Arc::new(crate::cache::CacheManager::with_defaults());
        // S-3 修复：实例级TTL管理器，与executor共享同一份Arc
        let ttl_manager = Arc::new(crate::storage::ttl::TtlManager::new());
        // v2：审计日志管理器绑定 storage + 启动后台 writer 线程，审计记录异步写入
        // 内置表 __audit_log（不再使用独立 JSONL 文件持久化）。
        // attach 失败 fail-open：降级为纯日志模式（审计不落表但不阻断启动）。
        let mut audit_manager =
            crate::protocol::audit_log::AuditLogManager::from_config(&config.audit)?;
        // 提取 retention 配置（retention_days/max_entries 任一 >0 时启用 GC 线程）
        let retention_cfg =
            crate::protocol::audit_log::AuditLogManager::retention_from_config(&config.audit);
        // P0-②（soak 双基线报告 §五）：enabled 开关接线——false 时不启动
        // writer（表仍建保 schema，record_* 走纯日志降级，审计不占内存）。
        let attach_result = if config.audit.enabled {
            audit_manager.attach_storage_with_retention(
                Arc::clone(&storage),
                &entity_graph,
                &relation_graph,
                retention_cfg,
            )
        } else {
            tracing::info!("audit disabled: schema only, writer not started");
            audit_manager
                .attach_storage_schema_only(Arc::clone(&storage), &entity_graph, &relation_graph)
        };
        if let Err(e) = attach_result {
            tracing::warn!(error = %e, "audit table init failed, degrading to log-only");
        }
        let audit_manager = Arc::new(audit_manager);
        // D3：实例级物化视图管理器（替代全局 GLOBAL_VIEW_MANAGER）
        #[cfg(feature = "mat-view")]
        let view_manager =
            Arc::new(crate::storage::materialized_view::MaterializedViewManager::new());
        // D3：实例级 CAMAL 调优缓存，同步注入存储层
        let camal_cache = Arc::new(crate::storage::camal_tuner::CamalParamsCache::new());
        storage.set_camal_cache(Arc::clone(&camal_cache));
        // 并发隔离基础设施：共享表锁 map + 表版本号 map（与 from_components 路径一致）
        let table_locks = Arc::new(dashmap::DashMap::new());
        let table_generations = Arc::new(dashmap::DashMap::new());
        let executor = crate::executor::DsqpExecutor::new(Arc::clone(&storage))
            .with_entity_graph(Arc::clone(&entity_graph))
            .with_relation_graph(Arc::clone(&relation_graph))
            .with_cache_manager(Arc::clone(&cache_manager))
            .with_ttl_manager(Arc::clone(&ttl_manager))
            .with_audit_manager(Arc::clone(&audit_manager))
            .with_admin_enabled(config.admin_enabled);
        #[cfg(feature = "mat-view")]
        let executor = executor.with_view_manager(view_manager);
        let _executor = executor
            .with_camal_cache(camal_cache)
            .with_table_locks(Arc::clone(&table_locks))
            .with_table_generations(Arc::clone(&table_generations))
            // Plan 23 S23.1：注入 RBAC 授权器（fail-closed 默认，仅超管理员放行）
            .with_authorizer(Arc::new(RbacAuthorizer::new(Arc::new(
                RoleRegistry::default(),
            ))));

        // 从配置初始化 AutoEmbed
        #[cfg(feature = "ai-native")]
        let embed_manager = init_embed_manager(&config);
        #[cfg(feature = "ai-native")]
        let embed_config = crate::storage::auto_embed::EmbedConfig {
            enabled: embed_manager.is_enabled(),
            provider_type: config.embed.provider.clone(),
            dimension: embed_manager.dimension(),
            target_fields: Vec::new(),
            remote_endpoint: None,
            best_effort: false,
        };

        let persist_dir = Some(path.to_path_buf());
        // F1 修复：与 PksDbBuilder.build 同源构造钩子链 + 共享 RoleRegistry，
        // 经 from_components 注入 executor 与 PksDb——此前 open_with_config 传
        // None×2，闸门对 config 打开的库静默失效（47c1fd78〔sha 验伪 2026-09-18〕 拆线遗留）。
        let role_registry = Arc::new(RoleRegistry::default());
        let sql_policy_registry = Arc::new(crate::auth::SqlPolicyRegistry::new());
        let hook_registry = crate::build_hook_registry(
            &audit_manager,
            &storage,
            &role_registry,
            &sql_policy_registry,
            #[cfg(feature = "distributed")]
            None,
        );
        let db = Self::from_components(
            storage,
            registry,
            persist_dir,
            audit_manager,
            #[cfg(feature = "distributed")]
            None,
            // cxl_pool：签名端 cfg=all(distributed, experimental-cxl)，调用端同门对齐
            #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
            None,
            #[cfg(feature = "distributed")]
            None,
            #[cfg(feature = "distributed")]
            None,
            #[cfg(feature = "distributed")]
            None,
            Some(Arc::clone(&role_registry)),
            Some(Arc::clone(&sql_policy_registry)),
            hook_registry,
            config.admin_enabled,
        )?;

        // 更新 executor 的 embed 状态（from_components 创建的 executor 需要单独设置）
        #[cfg(feature = "ai-native")]
        {
            let mut mgr = db.executor.embed_manager().write().map_err(|e| {
                crate::error::PksError::Internal(format!("failed to acquire embedding manager lock: {}", e))
            })?;
            *mgr = embed_manager;
        }
        #[cfg(feature = "ai-native")]
        {
            let mut cfg = db.executor.embed_config().write().map_err(|e| {
                crate::error::PksError::Internal(format!("failed to acquire embedding config lock: {}", e))
            })?;
            *cfg = embed_config;
        }

        db.apply_config(&config)?;
        // F8/F18: 与 open_path 共用 recover_from_disk，恢复 entity_graph / 向量索引 / AUTO_ID。
        // 此前 open_with_config 完全缺失恢复，通过 config 打开已有库时表全部丢失、
        // AUTO_ID 归零导致新插入覆盖既有数据。
        db.recover_from_disk()?;
        // plan31 2.1：用户目录初始化（与 builder 路径同款）——ensure 系统表 +
        // UserRegistry 加载 + 自定义角色回灌。open_memory 简单路径（无既有表）
        // 在 ensure 时静默建空表，代价一次 scan。
        {
            if let Err(e) = crate::auth::user_registry::ensure_user_tables(
                db.storage().as_ref(),
                &db.entity_graph(),
            ) {
                tracing::warn!(error = %e, "user tables ensure failed, user auth degraded to unavailable");
            } else {
                let reg = crate::auth::user_registry::global();
                reg.attach_storage(db.storage());
                if let Err(e) = reg.reload_from_storage() {
                    tracing::warn!(error = %e, "user registry startup load failed, per-user auth degraded");
                }
                if let Err(e) = crate::auth::user_registry::load_custom_roles_into(
                    role_registry.as_ref(),
                    db.storage().as_ref(),
                ) {
                    tracing::warn!(error = %e, "custom roles restore failed");
                }
            }
        }
        Ok(db)
    }

    /// 导出当前实例实际生效的配置快照
    ///
    /// 先读取 ArcSwap 中的配置快照，再用存储后端 getter 覆盖运行时参数。
    /// 这样热切换后的非存储配置不会因导出默认值而丢失。
    pub fn export_config(&self) -> PksResult<PksConfig> {
        let mut config = self.config_holder.load().as_ref().clone();
        config.bitcask.region_size_mb = self.storage.get_region_size_mb();
        config.bitcask.flush_interval_ms = self.storage.get_flush_interval_ms();
        config.bitcask.gc_threshold_regions = self.storage.get_gc_threshold();
        // 🟠-24：导出实际加密状态（而非配置默认值）
        config.bitcask.enable_encryption = self.storage.get_encryption_enabled();
        config.bitcask.crypto_provider = self.storage.get_crypto_provider();
        config.bitcask.enable_compression = self.storage.get_compression_enabled();
        // Plan 6: 从 registry 实际注册状态推导插件开关
        // Plan 18 P1.1: name() 已升级为 "<category>:<vendor>.<name>" 格式
        config.plugins.dsqp_enabled = self.registry.contains("protocol:pks.dsqp");
        config.plugins.bitcask_enabled = self.registry.contains("storage:pks.bitcask");
        config.plugins.pax_enabled = self.registry.contains("storage:pks.pax");
        config.plugins.crypto_enabled = self.registry.contains("security:pks.sm_crypto");
        Ok(config)
    }

    /// 增量切换配置并应用到存储后端（plan26 1.2：diff 应用 + 部分失败收集）。
    ///
    /// 与启动路径 apply_config（全量 + `?` 早退）不同：
    /// - 只对相对当前快照变化的字段调用 setter；
    /// - setter 失败不早退：收集进报告，其余字段继续应用；
    /// - 失败字段在写入新快照前回退旧值，保证 config() 快照与运行时一致
    ///   （不再出现"快照说已生效、运行时没生效"的分裂态）。
    pub fn update_config(&self, config: PksConfig) -> PksResult<ConfigApplyReport> {
        config.validate()?;
        let old = self.config_holder.load();
        let report = self.apply_config_diff(old.as_ref(), &config);
        let mut config = config;
        revert_failed_fields(&mut config, old.as_ref(), &report.failed);
        if !report.failed.is_empty() {
            tracing::warn!(
                fields = ?report.failed.iter().map(|f| f.field.as_str()).collect::<Vec<_>>(),
                "some config fields failed to apply, reverted to old values (see report)"
            );
        }
        self.config_holder.store(config);
        Ok(report)
    }

    /// 获取当前配置快照。
    pub fn config(&self) -> Arc<PksConfig> {
        self.config_holder.load()
    }
}
