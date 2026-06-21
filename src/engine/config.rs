/// PKS-DB 引擎配置接入模块
///
/// 提供 PksDb::open_with_config 和 export_config，将 PksConfig 与引擎实例关联。
use std::sync::Arc;

use crate::config::PksConfig;
use crate::error::PksResult;
use crate::plugin::PluginRegistry;

use super::vector_persist;
use super::PksDb;

impl PksDb {
    /// 使用指定配置打开持久化数据库
    ///
    /// 配置经校验后应用到存储后端，并加载已持久化的向量索引。
    pub fn open_with_config(path: &std::path::Path, config: PksConfig) -> PksResult<Self> {
        config.validate()?;
        let registry = Arc::new(PluginRegistry::from_config(&config.plugins));
        let storage = registry.create_persistent_backend_by("bitcask", path)?;
        let entity_graph = Arc::new(dashmap::DashMap::new());
        let relation_graph = Arc::new(crate::entity::RelationGraph::new());
        // P4.R1：把 entity_graph 注入到 storage 后端，使其与 PksDb 共享同一份注册表
        storage.inject_entity_graph(Arc::clone(&entity_graph));
        let executor = Arc::new(
            crate::executor::DsqpExecutor::new(Arc::clone(&storage))
                .with_entity_graph(Arc::clone(&entity_graph))
                .with_relation_graph(Arc::clone(&relation_graph)),
        );
        let db = Self {
            storage,
            executor,
            entity_graph,
            relation_graph,
            persist_dir: Some(path.to_path_buf()),
            registry,
            config_holder: super::config_holder::ConfigHolder::new(config.clone()),
            table_handles: dashmap::DashMap::new(),
        };
        db.apply_config(&config)?;
        vector_persist::load_vector_stores(&db.persist_dir, &db.executor);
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
    /// TODO（S1.24 未消费配置清单）：
    /// 以下配置段已定义但尚未在运行时消费，需在对应 Plan 接入：
    /// - `config.hnsw`（HnswConfig）→ 待 HNSW 模块重构（Plan 5/后续）
    /// - `config.bm25`（Bm25Config）→ 待 BM25 模块重构
    /// - `config.semantic_cache`（SemanticCacheConfig）→ 待语义缓存重构
    /// - `config.learning`（LearningConfig）→ 待自学习引擎实例化（Plan 4）
    /// - `config.security`（SecurityConfig）→ 待安全模块接入（Plan 2）
    /// - `config.bitcask.batch_buffer_kb` → 待 JournalWriter 接入
    fn apply_config(&self, config: &PksConfig) -> PksResult<()> {
        self.storage
            .set_region_size_mb(config.bitcask.region_size_mb)?;
        self.storage
            .set_flush_interval_ms(config.bitcask.flush_interval_ms)?;
        self.storage
            .set_gc_threshold(config.bitcask.gc_threshold_regions)?;
        Ok(())
    }
}
