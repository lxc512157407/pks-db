/// PKS-DB 引擎配置接入模块
///
/// 提供 PksDb::open_with_config 和 export_config，将 PksConfig 与引擎实例关联。
use std::sync::Arc;

use crate::auth::RoleRegistry;
use crate::auth::rbac::RbacAuthorizer;
use crate::config::PksConfig;
use crate::error::PksResult;
use crate::plugin::PluginRegistry;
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
                            let mut mgr = AutoEmbedManager::new();
                            mgr.set_provider(Box::new(
                                crate::storage::auto_embed::RemoteProvider::new(remote_config),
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
    pub fn open_with_config(path: &std::path::Path, config: PksConfig) -> PksResult<Self> {
        config.validate()?;
        let registry = Arc::new(PluginRegistry::from_config(&config.plugins));
        // F2a 修复：默认引擎从 "bitcask" 改为 "pax"。裸 BitcaskBackend 是纯行存形态
        // （永不旋转成列、无 GroupCommitWal），违反"存储只有 PAX 列存、bitcask 仅作
        // PaxBackend L0 行缓冲"的架构；PaxBackend::open_path 在同一目录打开 bitcask
        // 数据当 L0，存量数据目录天然迁移。
        let storage = registry.create_persistent_backend_by("pax", path)?;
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
        // 提取 retention 配置（retention_days > 0 时启用 GC 线程 + head_hash 恢复）
        let retention_cfg =
            crate::protocol::audit_log::AuditLogManager::retention_from_config(&config.audit);
        if let Err(e) = audit_manager.attach_storage_with_retention(
            Arc::clone(&storage),
            &entity_graph,
            &relation_graph,
            retention_cfg,
        ) {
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
            .with_audit_manager(Arc::clone(&audit_manager));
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
        // None×2，闸门对 config 打开的库静默失效（47c1fd78 拆线遗留）。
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
            #[cfg(feature = "distributed")]
            None,
            #[cfg(feature = "distributed")]
            None,
            #[cfg(feature = "distributed")]
            None,
            #[cfg(feature = "distributed")]
            None,
            Some(role_registry),
            hook_registry,
        )?;

        // 更新 executor 的 embed 状态（from_components 创建的 executor 需要单独设置）
        #[cfg(feature = "ai-native")]
        {
            let mut mgr = db.executor.embed_manager().write().map_err(|e| {
                crate::error::PksError::Internal(format!("获取嵌入管理器锁失败: {}", e))
            })?;
            *mgr = embed_manager;
        }
        #[cfg(feature = "ai-native")]
        {
            let mut cfg = db.executor.embed_config().write().map_err(|e| {
                crate::error::PksError::Internal(format!("获取嵌入配置锁失败: {}", e))
            })?;
            *cfg = embed_config;
        }

        db.apply_config(&config)?;
        // F8/F18: 与 open_path 共用 recover_from_disk，恢复 entity_graph / 向量索引 / AUTO_ID。
        // 此前 open_with_config 完全缺失恢复，通过 config 打开已有库时表全部丢失、
        // AUTO_ID 归零导致新插入覆盖既有数据。
        db.recover_from_disk()?;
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

    /// 原子切换配置并应用到存储后端。
    pub fn update_config(&self, config: PksConfig) -> PksResult<()> {
        config.validate()?;
        self.apply_config(&config)?;
        self.config_holder.store(config);
        Ok(())
    }

    /// 获取当前配置快照。
    pub fn config(&self) -> Arc<PksConfig> {
        self.config_holder.load()
    }

    /// 将配置应用到存储后端
    ///
    /// S1.24 未消费配置清单（待对应 Plan 接入）：
    /// 以下配置段已定义但尚未在运行时消费，会输出 warn 日志提醒用户。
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

        // 对未消费的配置段输出警告，提醒用户这些配置当前不会生效
        let mut unapplied = Vec::new();
        if config.hnsw.ef_construction > 0 || config.hnsw.m > 0 {
            unapplied.push("hnsw");
        }
        if config.bm25.k1 > 0.0 || config.bm25.b > 0.0 {
            unapplied.push("bm25");
        }
        if config.semantic_cache.similarity_threshold > 0.0 || config.semantic_cache.max_entries > 0
        {
            unapplied.push("semantic_cache");
        }
        if config.learning.unified_learning_rate > 0.0 || config.learning.gnn_learning_rate > 0.0 {
            unapplied.push("learning");
        }
        if !config.security.actuate_whitelist.is_empty()
            || !config.security.tls_min_version.is_empty()
        {
            unapplied.push("security");
        }
        if config.bitcask.batch_buffer_kb > 0 {
            unapplied.push("bitcask.batch_buffer_kb");
        }
        if !unapplied.is_empty() {
            tracing::warn!(
                sections = %unapplied.join(", "),
                "以下配置段已设置但尚未接入运行时，当前不会生效"
            );
        }

        Ok(())
    }
}
