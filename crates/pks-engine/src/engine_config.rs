/// PKS-DB 引擎配置接入模块
///
/// 提供 PksDb::open_with_config 和 export_config，将 PksConfig 与引擎实例关联。
use std::sync::Arc;

use crate::auth::RoleRegistry;
use crate::auth::rbac::RbacAuthorizer;
use crate::config::{ConfigApplyReport, ConfigFieldFailure, PksConfig};
use crate::error::{PksError, PksResult};
use crate::plugin::{PluginRegistry, PluginRegistryExt};
#[cfg(feature = "ai-native")]
use crate::storage::auto_embed::{AutoEmbedManager, EmbedPreset};

use super::PksDb;
#[cfg(feature = "ai-native")]
use std::str::FromStr;

/// 从配置初始化 AutoEmbedManager
#[cfg(feature = "ai-native")]
fn init_embed_manager(config: &PksConfig) -> AutoEmbedManager {
    let embed_config = &config.embed;

    // 尝试解析 provider
    if let Ok(preset) = EmbedPreset::from_str(&embed_config.provider) {
        match preset {
            EmbedPreset::Dummy => {
                return AutoEmbedManager::new_dummy(embed_config.dimension.max(256));
            }
            EmbedPreset::Passthrough => {
                return AutoEmbedManager::new();
            }
            _ => {
                // 远程服务预设
                if let Some(service_config) =
                    embed_config.get_service_config(&embed_config.provider)
                {
                    match service_config.to_remote_config() {
                        Ok(remote_config) => {
                            // plan23 接线：[embed.<service>].max_retries 应用到 provider
                            //（0/未设 = 单次尝试，B127 fail-fast 语义不变）
                            let max_retries = service_config.max_retries.unwrap_or(0);
                            let mut mgr = AutoEmbedManager::new();
                            mgr.set_provider(Box::new(
                                crate::storage::auto_embed::RemoteProvider::new(remote_config)
                                    .with_max_retries(max_retries),
                            ));
                            return mgr;
                        }
                        Err(e) => {
                            tracing::warn!(
                                "初始化向量服务 {} 失败: {}, 使用 Dummy",
                                embed_config.provider,
                                e
                            );
                        }
                    }
                }
            }
        }
    }

    // 默认使用 Dummy
    tracing::info!(
        "未配置向量服务，使用 DummyProvider (dim={})",
        embed_config.dimension.max(256)
    );
    AutoEmbedManager::new_dummy(embed_config.dimension.max(256))
}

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
            tracing::warn!("pax 未注册（PluginConfig 禁用），open_with_config 回退 bitcask");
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
            tracing::info!("audit.enabled=false：审计表仅建 schema，不启动 writer（纯日志模式）");
            audit_manager
                .attach_storage_schema_only(Arc::clone(&storage), &entity_graph, &relation_graph)
        };
        if let Err(e) = attach_result {
            tracing::warn!(error = %e, "审计表初始化失败，审计降级为纯日志（不落表）");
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
        };

        let persist_dir = Some(path.to_path_buf());
        // F1 修复：与 PksDbBuilder.build 同源构造钩子链 + 共享 RoleRegistry，
        // 经 from_components 注入 executor 与 PksDb——此前 open_with_config 传
        // None×2，闸门对 config 打开的库静默失效（47c1fd78〔sha 验伪 2026-09-18〕 拆线遗留）。
        let role_registry = Arc::new(RoleRegistry::default());
        let hook_registry = super::build_hook_registry(
            &audit_manager,
            &storage,
            &role_registry,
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
                tracing::warn!(error = %e, "user tables ensure 失败（用户认证面降级为不可用）");
            } else {
                let reg = crate::auth::user_registry::global();
                reg.attach_storage(db.storage());
                if let Err(e) = reg.reload_from_storage() {
                    tracing::warn!(error = %e, "user registry 启动加载失败（per-user 认证降级）");
                }
                if let Err(e) = crate::auth::user_registry::load_custom_roles_into(
                    role_registry.as_ref(),
                    db.storage().as_ref(),
                ) {
                    tracing::warn!(error = %e, "custom roles 启动回灌失败");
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
                "部分配置字段应用失败，已回退旧值（详见返回报告）"
            );
        }
        self.config_holder.store(config);
        Ok(report)
    }

    /// 获取当前配置快照。
    pub fn config(&self) -> Arc<PksConfig> {
        self.config_holder.load()
    }

    /// 将配置应用到存储后端（启动路径：全量应用 + `?` 早退）
    ///
    /// 仅 open_with_config 使用——"配不对就打不开"语义下早退是正确的。
    /// 运行时热切换走 apply_config_diff（增量 + 失败收集）。
    ///
    /// S1.24 死旋钮清单已清零（2026-09-05）：bm25.k1/b、hnsw.ef_search/m/m0/
    /// ef_construction、semantic_cache.max_entries/similarity_threshold、
    /// learning 五学习率、security.actuate_whitelist（执行器注入）、
    /// bitcask.batch_buffer_kb 全部接线；tls_min_version 于 http.rs 协议
    /// 版本协商生效（listener 构建期定型，热改仍 C 类拒绝）。
    fn apply_config(&self, config: &PksConfig) -> PksResult<()> {
        self.storage
            .set_region_size_mb(config.bitcask.region_size_mb)?;
        self.storage
            .set_flush_interval_ms(config.bitcask.flush_interval_ms)?;
        self.storage
            .set_gc_threshold(config.bitcask.gc_threshold_regions)?;
        // 🟠-24：热切换加密开关（Dashboard 配置驱动，替代 PKSDB_SECURE_RECORD 环境变量）
        self.storage.set_encryption(
            config.bitcask.enable_encryption,
            &config.bitcask.crypto_provider,
        )?;
        // 压缩开关
        self.storage
            .set_compression(config.bitcask.enable_compression)?;

        // 读路径运行时基线（2026-09-05 审计 O2：启动/热切换不对称修复）。
        // 此前这些配置只有 admin PUT 热切换（apply_config_diff）生效、重启即
        // 静默失效；现启动路径用同一批 setter 建立基线，语义与热路径一致。
        // 值未设置/越界（ef_search=0、k1<=0、b 出 [0,1]）时跳过不造新错误
        // 路径——合法性已由 open_with_config 的 config.validate() 前置把关。
        // hnsw.m/ef_construction 等结构参数无运行时 setter，仍走下方 unapplied 警告。
        #[cfg(feature = "vector-search")]
        if config.hnsw.ef_search > 0 {
            crate::storage::vector::EF_SEARCH_RUNTIME.store(
                config.hnsw.ef_search,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        if config.bm25.k1 > 0.0 {
            crate::storage::bm25::set_runtime_k1(config.bm25.k1);
        }
        if (0.0..=1.0).contains(&config.bm25.b) {
            crate::storage::bm25::set_runtime_b(config.bm25.b);
        }
        #[cfg(feature = "vector-search")]
        {
            crate::storage::vector::MAX_ENTRIES_RUNTIME.store(
                config.semantic_cache.max_entries,
                std::sync::atomic::Ordering::Relaxed,
            );
        }

        // [learning] 五学习率 + [semantic_cache].similarity_threshold + [hnsw]
        // 结构参数（2026-09-05 死旋钮接线，经 pks-vector learning_params 静态）。
        // 均为构造期参数：热切换更新静态只影响后续新建实例；hnsw 仅影响
        // 新建索引（持久化索引按文件头恢复，不受影响）。
        // ⚠️ 行为变更：[hnsw] 配置默认 ef_construction=200 vs RouterConfig
        // 历史硬编码 100——未自定义配置的用户新建索引生效值 100→200
        // （建图变慢、召回升高）。m/m0 历史值与配置默认一致，无变化。
        #[cfg(feature = "vector-search")]
        {
            use crate::storage::vector::learning_params as lp;
            if config.learning.unified_learning_rate > 0.0 {
                lp::UNIFIED_LEARNING_RATE.store(
                    config.learning.unified_learning_rate.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.learning.litune_learning_rate > 0.0 {
                lp::LITUNE_LEARNING_RATE.store(
                    config.learning.litune_learning_rate.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.learning.transql_learning_rate > 0.0 {
                lp::TRANSQL_LEARNING_RATE.store(
                    config.learning.transql_learning_rate.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.learning.gnn_learning_rate > 0.0 {
                lp::GNN_LEARNING_RATE.store(
                    config.learning.gnn_learning_rate.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.learning.cache_learning_rate > 0.0 {
                lp::CACHE_LEARNING_RATE.store(
                    config.learning.cache_learning_rate.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.semantic_cache.similarity_threshold > 0.0 {
                lp::SIMILARITY_THRESHOLD.store(
                    config.semantic_cache.similarity_threshold.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
            if config.hnsw.m > 0 {
                lp::HNSW_M_BUILD.store(config.hnsw.m, std::sync::atomic::Ordering::Relaxed);
            }
            if config.hnsw.m0 > 0 {
                lp::HNSW_M0_BUILD.store(config.hnsw.m0, std::sync::atomic::Ordering::Relaxed);
            }
            if config.hnsw.ef_construction > 0 {
                lp::HNSW_EF_CONSTRUCTION_BUILD.store(
                    config.hnsw.ef_construction,
                    std::sync::atomic::Ordering::Relaxed,
                );
            }
        }

        // [security].actuate_whitelist（2026-09-05 接线）：非空 = deny-by-default
        // 白名单注入执行器；env PKS_ACTUATE_WHITELIST 降级为未配置时的回落。
        // 启动期生效；热切换保持 C 类拒绝（安全边界不静默热变更）。
        pks_executor::actuate::set_actuate_whitelist(config.security.actuate_whitelist.clone());

        // [bitcask].batch_buffer_kb（2026-09-05 接线）：写批缓冲启动基线；
        // CAMAL 调参器激活后仍拥有运行时覆盖权（sync_camal_writer_params）。
        self.storage.set_batch_buffer_kb(config.bitcask.batch_buffer_kb)?;

        Ok(())
    }

    /// 增量 diff 应用：只对相对旧快照变化的字段调 setter，失败收集不早退
    /// 复杂度来自逐字段的 diff 比较 + setter 调用穷举（每个配置项一段）。
    #[allow(clippy::cognitive_complexity)]
    fn apply_config_diff(&self, old: &PksConfig, new: &PksConfig) -> ConfigApplyReport {
        let mut report = ConfigApplyReport::default();
        let (b_old, b_new) = (&old.bitcask, &new.bitcask);

        if b_old.region_size_mb != b_new.region_size_mb {
            record_outcome(
                &mut report,
                "bitcask.region_size_mb",
                self.storage.set_region_size_mb(b_new.region_size_mb),
            );
        }
        if b_old.flush_interval_ms != b_new.flush_interval_ms {
            record_outcome(
                &mut report,
                "bitcask.flush_interval_ms",
                self.storage.set_flush_interval_ms(b_new.flush_interval_ms),
            );
        }
        if b_old.gc_threshold_regions != b_new.gc_threshold_regions {
            record_outcome(
                &mut report,
                "bitcask.gc_threshold_regions",
                self.storage.set_gc_threshold(b_new.gc_threshold_regions),
            );
        }
        // 加密是 (开关, provider) 复合 setter：任一变化即整体重设
        if b_old.enable_encryption != b_new.enable_encryption
            || b_old.crypto_provider != b_new.crypto_provider
        {
            record_outcome(
                &mut report,
                "bitcask.enable_encryption",
                self.storage
                    .set_encryption(b_new.enable_encryption, &b_new.crypto_provider),
            );
        }
        if b_old.enable_compression != b_new.enable_compression {
            record_outcome(
                &mut report,
                "bitcask.enable_compression",
                self.storage.set_compression(b_new.enable_compression),
            );
        }

        // security.rls_mode（plan26 阶段 2a 接线）：全局 AtomicU8 setter，
        // 读侧 rls_mode() 每次查询实时加载，热切换即时生效。
        // B 类危险热调的权限门与审计在 admin API 层（admin/config.rs），
        // 这里只负责生效，不重复设防。
        if old.security.rls_mode != new.security.rls_mode {
            match parse_rls_mode(&new.security.rls_mode) {
                Ok(mode) => record_outcome(
                    &mut report,
                    "security.rls_mode",
                    apply_rls_mode(mode),
                ),
                Err(msg) => report.failed.push(ConfigFieldFailure {
                    field: "security.rls_mode".to_string(),
                    error: msg,
                }),
            }
        }

        // hnsw.ef_search（plan26 阶段 2b）：读侧原子覆盖，只影响搜索宽度；
        // m/m0/ef_construction 等 C 类结构参数不接（见下方 unwired 段）。
        #[cfg(feature = "vector-search")]
        if old.hnsw.ef_search != new.hnsw.ef_search {
            let ef = new.hnsw.ef_search;
            let outcome = if ef == 0 {
                Err(PksError::ConfigError(format!(
                    "invalid hnsw.ef_search {ef}: must be > 0"
                )))
            } else {
                crate::storage::vector::EF_SEARCH_RUNTIME.store(
                    ef,
                    std::sync::atomic::Ordering::Relaxed,
                );
                Ok(())
            };
            record_outcome(&mut report, "hnsw.ef_search", outcome);
        }
        // bm25.k1/b（plan26 阶段 2b）：读侧原子覆盖；运行时覆盖优先于
        // auto_tune 自适应结果（管理员显式设置 > 自动调参）。
        if old.bm25.k1 != new.bm25.k1 {
            let k1 = new.bm25.k1;
            let outcome = if k1 <= 0.0 {
                Err(PksError::ConfigError(format!(
                    "invalid bm25.k1 {k1}: must be > 0"
                )))
            } else {
                crate::storage::bm25::set_runtime_k1(k1);
                Ok(())
            };
            record_outcome(&mut report, "bm25.k1", outcome);
        }

        if old.bm25.b != new.bm25.b {
            let b = new.bm25.b;
            let outcome = if !(0.0..=1.0).contains(&b) {
                Err(PksError::ConfigError(format!(
                    "invalid bm25.b {b}: must be in [0,1]"
                )))
            } else {
                crate::storage::bm25::set_runtime_b(b);
                Ok(())
            };
            record_outcome(&mut report, "bm25.b", outcome);
        }
        // semantic_cache.max_entries（plan26 阶段 2c）：读侧原子覆盖；
        // 未覆盖时基线由 λ-Tune 调参器每次搜索刷新（set_max_entries 链），
        // 管理员覆盖优先于调参基线。
        #[cfg(feature = "vector-search")]
        if old.semantic_cache.max_entries != new.semantic_cache.max_entries {
            let entries = new.semantic_cache.max_entries;
            crate::storage::vector::MAX_ENTRIES_RUNTIME.store(
                entries,
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "semantic_cache.max_entries", Ok(()));
        }

        // similarity_threshold + 五学习率 + hnsw 结构参数（2026-09-05 接线）。
        // 阈值/学习率写运行时静态（构造期参数：只影响后续新建实例/条目盖章）；
        // hnsw 结构参数仅影响新建索引。
        #[cfg(feature = "vector-search")]
        if old.semantic_cache.similarity_threshold != new.semantic_cache.similarity_threshold {
            let thr = new.semantic_cache.similarity_threshold;
            let outcome = if thr > 0.0 {
                crate::storage::vector::learning_params::SIMILARITY_THRESHOLD.store(
                    thr.to_bits(),
                    std::sync::atomic::Ordering::Relaxed,
                );
                Ok(())
            } else {
                Err(PksError::ConfigError(format!(
                    "invalid semantic_cache.similarity_threshold {thr}: must be > 0"
                )))
            };
            record_outcome(&mut report, "semantic_cache.similarity_threshold", outcome);
        }
        #[cfg(feature = "vector-search")]
        if old.learning.unified_learning_rate != new.learning.unified_learning_rate
            && new.learning.unified_learning_rate > 0.0
        {
            crate::storage::vector::learning_params::UNIFIED_LEARNING_RATE.store(
                new.learning.unified_learning_rate.to_bits(),
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "learning.unified_learning_rate", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.learning.litune_learning_rate != new.learning.litune_learning_rate
            && new.learning.litune_learning_rate > 0.0
        {
            crate::storage::vector::learning_params::LITUNE_LEARNING_RATE.store(
                new.learning.litune_learning_rate.to_bits(),
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "learning.litune_learning_rate", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.learning.transql_learning_rate != new.learning.transql_learning_rate
            && new.learning.transql_learning_rate > 0.0
        {
            crate::storage::vector::learning_params::TRANSQL_LEARNING_RATE.store(
                new.learning.transql_learning_rate.to_bits(),
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "learning.transql_learning_rate", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.learning.gnn_learning_rate != new.learning.gnn_learning_rate
            && new.learning.gnn_learning_rate > 0.0
        {
            crate::storage::vector::learning_params::GNN_LEARNING_RATE.store(
                new.learning.gnn_learning_rate.to_bits(),
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "learning.gnn_learning_rate", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.learning.cache_learning_rate != new.learning.cache_learning_rate
            && new.learning.cache_learning_rate > 0.0
        {
            crate::storage::vector::learning_params::CACHE_LEARNING_RATE.store(
                new.learning.cache_learning_rate.to_bits(),
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "learning.cache_learning_rate", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.hnsw.m != new.hnsw.m && new.hnsw.m > 0 {
            crate::storage::vector::learning_params::HNSW_M_BUILD.store(
                new.hnsw.m,
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "hnsw.m(新建索引生效)", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.hnsw.m0 != new.hnsw.m0 && new.hnsw.m0 > 0 {
            crate::storage::vector::learning_params::HNSW_M0_BUILD.store(
                new.hnsw.m0,
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "hnsw.m0(新建索引生效)", Ok(()));
        }
        #[cfg(feature = "vector-search")]
        if old.hnsw.ef_construction != new.hnsw.ef_construction && new.hnsw.ef_construction > 0 {
            crate::storage::vector::learning_params::HNSW_EF_CONSTRUCTION_BUILD.store(
                new.hnsw.ef_construction,
                std::sync::atomic::Ordering::Relaxed,
            );
            record_outcome(&mut report, "hnsw.ef_construction(新建索引生效)", Ok(()));
        }

        // bitcask 批缓冲基线（2026-09-05 接线；CAMAL 激活后拥有运行时覆盖权）
        if b_old.batch_buffer_kb != b_new.batch_buffer_kb {
            record_outcome(
                &mut report,
                "bitcask.batch_buffer_kb",
                self.storage.set_batch_buffer_kb(b_new.batch_buffer_kb),
            );
        }

        // 已变化但未接线的段。区别于启动路径的"设了就 warn"：热切换只对
        // 本次实际修改过的段提醒，避免每次 PUT 都重复警告未动过的段。
        let mut h_old = old.hnsw.clone();
        h_old.ef_search = new.hnsw.ef_search;
        // m/m0/ef_construction 已接线（2026-09-05，新建索引生效）
        h_old.m = new.hnsw.m;
        h_old.m0 = new.hnsw.m0;
        h_old.ef_construction = new.hnsw.ef_construction;
        if h_old != new.hnsw {
            report
                .unwired_sections
                .push("hnsw(level_mult/dim/pq_m/search_patience 等结构参数)".to_string());
        }
        let mut bm_old = old.bm25.clone();
        bm_old.k1 = new.bm25.k1;
        bm_old.b = new.bm25.b;
        if bm_old != new.bm25 {
            report
                .unwired_sections
                .push("bm25(delta/variant)".to_string());
        }
        #[cfg(feature = "vector-search")]
        {
            let mut sc_old = old.semantic_cache.clone();
            sc_old.max_entries = new.semantic_cache.max_entries;
            // similarity_threshold 已接线（2026-09-05）
            sc_old.similarity_threshold = new.semantic_cache.similarity_threshold;
            if sc_old != new.semantic_cache {
                report
                    .unwired_sections
                    .push("semantic_cache(ttl/epsilon/reward_window 等 RL 参数)".to_string());
            }
        }
        // 三字段热改均拒绝（C 类，语义更新于 2026-09-05 接线后）：
        // tls_min_version 已接线（http.rs 协议版本协商，listener 构建期定型）；
        // actuate_whitelist 已接线（启动期注入执行器，安全边界不静默热变更）；
        // key_zeroize 由 zeroize crate 编译期决定（无运行时对象）。
        for (field, changed) in [
            (
                "security.tls_min_version",
                old.security.tls_min_version != new.security.tls_min_version,
            ),
            (
                "security.actuate_whitelist",
                old.security.actuate_whitelist != new.security.actuate_whitelist,
            ),
            (
                "security.key_zeroize",
                old.security.key_zeroize != new.security.key_zeroize,
            ),
        ] {
            if changed {
                report.failed.push(ConfigFieldFailure {
                    field: field.to_string(),
                    error: "class-C field: not hot-swappable, restart with \
                            updated config required"
                        .to_string(),
                });
            }
        }
        // cluster 段（plan26 3.3 前置核验结论）：
        // - 拓扑/身份/复制因子 = C 类结构参数：Raft 成员与 shard map 在 build 时
        //   固化（无 add_learner/change_membership 运行时变更 API，storage_peer
        //   拓扑不重算），热改明确拒绝——重启生效（改 pks.toml 后 restart）。
        // - auto_split/auto_split_threshold/auto_scale = A 类读侧开关：runtime
        //   持有 AtomicBool/AtomicU64，已有 set_auto_split/set_auto_scale setter，
        //   threshold setter 本轮补齐（原子化）。
        // - cdc_enabled/compute_local_cache = C 类：builder 时注入物（CDC manager
        //   / 本地缓存实例）运行中不可注入移除。
        // - cluster.enabled = B 类核心开关：翻转等价于单机↔分布式切换，
        //   存储路径完全不同，按 C 类处理（明确拒绝）。
        #[cfg(feature = "distributed")]
        {
            let (c_old, c_new) = (&old.cluster, &new.cluster);
            if let Some(rt) = self.distributed.as_ref() {
                if c_old.auto_split != c_new.auto_split {
                    rt.set_auto_split(c_new.auto_split);
                    record_outcome(&mut report, "cluster.auto_split", Ok(()));
                }
                if c_old.auto_split_threshold != c_new.auto_split_threshold {
                    let t = c_new.auto_split_threshold;
                    let outcome = if t == 0 {
                        Err(PksError::ConfigError(
                            "invalid cluster.auto_split_threshold: must be >= 1".into(),
                        ))
                    } else {
                        rt.set_auto_split_threshold(t);
                        Ok(())
                    };
                    record_outcome(&mut report, "cluster.auto_split_threshold", outcome);
                }
                if c_old.auto_scale != c_new.auto_scale {
                    rt.set_auto_scale(c_new.auto_scale);
                    record_outcome(&mut report, "cluster.auto_scale", Ok(()));
                }
            }
        }
        let (c_old, c_new) = (&old.cluster, &new.cluster);
        for (field, changed) in [
            (
                "cluster.enabled",
                c_old.enabled != c_new.enabled,
            ),
            (
                "cluster.nodes/local_id/replication_factor/mode",
                c_old.local_id != c_new.local_id
                    || c_old.nodes != c_new.nodes
                    || c_old.replication_factor != c_new.replication_factor
                    || c_old.mode != c_new.mode,
            ),
            (
                "cluster.cdc_enabled/compute_local_cache",
                c_old.cdc_enabled != c_new.cdc_enabled
                    || c_old.compute_local_cache != c_new.compute_local_cache,
            ),
        ] {
            if changed {
                report.failed.push(ConfigFieldFailure {
                    field: field.to_string(),
                    error: "class-C field: cluster topology/identity is fixed at \
                            build time (no runtime Raft membership change), \
                            restart with updated config required"
                        .to_string(),
                });
            }
        }
        #[cfg(not(feature = "distributed"))]
        if old.cluster != new.cluster {
            report.unwired_sections.push(
                "cluster(distributed feature not compiled)".to_string(),
            );
        }
        // audit 段（plan26 3.9 前置核验结论）：
        // - retention_days/archive_dir/gc_interval_secs = 构建期接线——
        //   retention_from_config 在引擎构造时提取并 move 进 GC 线程
        //   （audit_log.rs start_retention_gc），运行时改配置不会重启线程，
        //   归 C 类明确拒绝（否则静默假热切换：配置说 7 天、线程仍跑旧值）。
        // - enabled = writer 语义在 attach_storage 时定死；dir/fsync_interval_secs
        //   已废弃（v2 审计走内置表）。整段按 C 类处理。
        if old.audit != new.audit {
            report.failed.push(ConfigFieldFailure {
                field: "audit(retention_days/archive_dir/gc_interval_secs/enabled)"
                    .to_string(),
                error: "class-C field: audit retention GC thread params are fixed at \
                        build time (retention_from_config moves them into the GC \
                        thread), restart with updated config required"
                    .to_string(),
            });
        }
        if b_old.batch_buffer_kb != b_new.batch_buffer_kb {
            report.unwired_sections.push("bitcask.batch_buffer_kb".to_string());
        }
        // embed.cache/fallback（plan26 阶段 4.2）：cache 容量在 init_embed_manager
        // 构建期烘进 provider（RemoteProviderConfig.cache_capacity →
        // EmbedCache::with_capacity），fallback 亦无运行时 setter——按 C 类
        // unwired 处理而非 failed：正当路径是 persist 落盘 + 重启生效
        // （failed 会回退快照导致连落盘都做不到）。
        if old.embed.cache != new.embed.cache || old.embed.fallback != new.embed.fallback {
            report.unwired_sections.push(
                "embed(cache/fallback baked into provider at build time; \
                 persist + restart to apply)"
                    .to_string(),
            );
        }
        if !report.unwired_sections.is_empty() {
            tracing::warn!(
                sections = %report.unwired_sections.join(", "),
                "以下已变更配置段尚未接入运行时，本次修改不会生效（plan26 阶段 2 接线）"
            );
        }
        report
    }
}

/// 记录单字段 setter 结果（成功进 applied，失败进 failed 不早退）
fn record_outcome(report: &mut ConfigApplyReport, field: &str, result: PksResult<()>) {
    match result {
        Ok(()) => report.applied.push(field.to_string()),
        Err(e) => report.failed.push(ConfigFieldFailure {
            field: field.to_string(),
            error: e.to_string(),
        }),
    }
}

/// 解析 rls_mode 配置字符串（与 main.rs 启动路径同一词表）
fn parse_rls_mode(s: &str) -> Result<crate::auth::RlsMode, String> {
    match s {
        "off" => Ok(crate::auth::RlsMode::Off),
        "owner" => Ok(crate::auth::RlsMode::Owner),
        "strict" => Ok(crate::auth::RlsMode::Strict),
        other => Err(format!(
            "invalid security.rls_mode '{other}': expected off | owner | strict"
        )),
    }
}

/// 应用 rls_mode 到全局开关（包一层 PksResult 以复用 record_outcome）
fn apply_rls_mode(mode: crate::auth::RlsMode) -> PksResult<()> {
    crate::auth::set_rls_mode(mode);
    Ok(())
}

/// 将失败字段回退为旧值，保证新快照只含实际生效的值（部分失败不分裂）
///
/// 测试可达性：集成测试（tests/plan26_config_apply_tests.rs）直接测回退语义。
/// 真实 setter 无必失败向量，部分失败路径只能靠函数级测试覆盖。
pub fn revert_failed_fields(
    new: &mut PksConfig,
    old: &PksConfig,
    failed: &[ConfigFieldFailure],
) {
    for f in failed {
        match f.field.as_str() {
            "bitcask.region_size_mb" => {
                new.bitcask.region_size_mb = old.bitcask.region_size_mb
            }
            "bitcask.flush_interval_ms" => {
                new.bitcask.flush_interval_ms = old.bitcask.flush_interval_ms
            }
            "bitcask.gc_threshold_regions" => {
                new.bitcask.gc_threshold_regions = old.bitcask.gc_threshold_regions
            }
            // 复合 setter：开关与 provider 成对回退
            "bitcask.enable_encryption" => {
                new.bitcask.enable_encryption = old.bitcask.enable_encryption;
                new.bitcask.crypto_provider = old.bitcask.crypto_provider.clone();
            }
            "bitcask.enable_compression" => {
                new.bitcask.enable_compression = old.bitcask.enable_compression
            }
            "security.rls_mode" => new.security.rls_mode = old.security.rls_mode.clone(),
            "security.tls_min_version" => {
                new.security.tls_min_version = old.security.tls_min_version.clone()
            }
            "security.actuate_whitelist" => {
                new.security.actuate_whitelist = old.security.actuate_whitelist.clone()
            }
            "security.key_zeroize" => new.security.key_zeroize = old.security.key_zeroize,
            "hnsw.ef_search" => new.hnsw.ef_search = old.hnsw.ef_search,
            "bm25.k1" => new.bm25.k1 = old.bm25.k1,
            "bm25.b" => new.bm25.b = old.bm25.b,
            "semantic_cache.max_entries" => {
                new.semantic_cache.max_entries = old.semantic_cache.max_entries
            }
            // cluster C 类拒绝字段回退（plan26 3.3）：拓扑/身份/复制因子成组回退
            "cluster.enabled" => {
                new.cluster.enabled = old.cluster.enabled;
            }
            "cluster.nodes/local_id/replication_factor/mode" => {
                new.cluster.local_id = old.cluster.local_id;
                new.cluster.nodes = old.cluster.nodes.clone();
                new.cluster.replication_factor = old.cluster.replication_factor;
                new.cluster.mode = old.cluster.mode;
            }
            "cluster.cdc_enabled/compute_local_cache" => {
                new.cluster.cdc_enabled = old.cluster.cdc_enabled;
                new.cluster.compute_local_cache = old.cluster.compute_local_cache;
            }
            _ => {}
        }
    }
}

// ────────────────── 覆盖测试（revert_failed_fields 纯函数）──────────────────

#[cfg(test)]
mod revert_failed_fields_tests {
    use super::*;

    fn failed(field: &str) -> ConfigFieldFailure {
        ConfigFieldFailure { field: field.into(), error: "test".into() }
    }

    /// 单字段回退：hnsw.ef_search 恢复旧值
    #[test]
    fn reverts_hnsw_ef_search() {
        let mut old = PksConfig::default();
        old.hnsw.ef_search = 100;
        let mut new = PksConfig::default();
        new.hnsw.ef_search = 999;
        revert_failed_fields(&mut new, &old, &[failed("hnsw.ef_search")]);
        assert_eq!(new.hnsw.ef_search, 100, "失败字段回退为旧值");
    }

    /// 成功字段不回退：未列出的字段保持新值
    #[test]
    fn keeps_applied_fields() {
        let old = PksConfig::default();
        let mut new = PksConfig::default();
        new.bm25.k1 = 2.5;
        new.hnsw.ef_search = 999;
        revert_failed_fields(&mut new, &old, &[failed("hnsw.ef_search")]);
        assert_eq!(new.bm25.k1, 2.5, "成功字段保留新值");
        assert_eq!(new.hnsw.ef_search, old.hnsw.ef_search);
    }

    /// 复合成组回退：enable_encryption 带 crypto_provider 一起回
    #[test]
    fn reverts_composite_encryption_pair() {
        let mut old = PksConfig::default();
        old.bitcask.enable_encryption = false;
        old.bitcask.crypto_provider = "sm4".into();
        let mut new = PksConfig::default();
        new.bitcask.enable_encryption = true;
        new.bitcask.crypto_provider = "aes".into();
        revert_failed_fields(&mut new, &old, &[failed("bitcask.enable_encryption")]);
        assert_eq!(new.bitcask.enable_encryption, false, "开关回退");
        assert_eq!(new.bitcask.crypto_provider, "sm4", "provider 成对回退");
    }
}

// ── §11.95 续：open_with_config 装配路径的 F1 钩子接线专测 ──────────────
// （builder 路径的 memory 版见 builder_state_tests；本测锁定"两条生产装配
// 路径共用同一份钩子链"的另一半——open_with_config 此前传 None 闸门静默失效。）

#[cfg(all(test, feature = "distributed"))]
mod open_with_config_f1_tests {
    use super::*;

    /// open_with_config 装配路径：hook_registry 必须接线（F1 修复另一半）。
    #[test]
    fn open_with_config_wires_hook_registry_f1() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = crate::PksDb::open_with_config(dir.path(), PksConfig::default())
            .expect("open_with_config 应成功");
        let registry = db
            .hook_registry
            .as_ref()
            .expect("F1：open_with_config 应接线钩子链（此前传 None 闸门静默失效）");
        let names = registry.names();
        assert!(names.contains(&"authz"), "权限闸门应在位: {names:?}");
        assert!(names.contains(&"ownership"), "归属闸门应在位: {names:?}");
        drop(db);
    }
}
