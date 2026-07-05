/// PKS-DB 引擎 v0.5 - 自研 Bitcask 存储引擎
use crate::entity::{EntityDef, RelationGraph};
use crate::error::PksResult;
use crate::executor::DsqpExecutor;
use crate::plugin::PluginRegistry;
use crate::protocol::DsqpRequest;
use crate::storage::pipeline_core::builder::PipelineBuilder;
use crate::storage::pks_backend::StorageBackend;
use crate::storage::table::TableHandle;
use std::sync::Arc;
use tokio::task::JoinSet;

mod builder;
mod config;
mod config_holder;
#[doc(hidden)]
pub mod entity_persist;
mod table_handles;
mod vector_persist;

pub use builder::PksDbBuilder;
#[doc(hidden)]
pub use config_holder::ConfigHolder;

/// PKS-DB 数据库引擎
pub struct PksDb {
    storage: Arc<dyn StorageBackend>,
    /// 持久化的 DSQP 执行器实例（承载所有实例级状态）
    pub(crate) executor: Arc<DsqpExecutor>,
    /// 实体注册表（实例级隔离，Plan 4 P4.R1）
    ///
    /// 共享给所有衍生 DsqpExecutor（async/backup/restore），替代全局 ENTITY_GRAPH。
    entity_graph: Arc<dashmap::DashMap<String, EntityDef>>,
    /// 关系图实例（实例级隔离，Plan 4 P4.R1：替代全局 RELATION_GRAPH）
    ///
    /// 与 entity_graph 同源，由 PksDb 持有共享 Arc，所有衍生 executor 注入同一份引用。
    relation_graph: Arc<RelationGraph>,
    /// 向量索引持久化目录（open_path 时设置）
    persist_dir: Option<std::path::PathBuf>,
    /// 插件注册中心（Plan 6 插件化架构）
    registry: Arc<PluginRegistry>,
    /// 当前配置快照（Plan 5 S5.20：ArcSwap 热切换）
    config_holder: config_holder::ConfigHolder,
    /// 表级组合句柄（Plan 5 S5.14/S5.15）
    table_handles: dashmap::DashMap<String, Arc<TableHandle>>,
}

impl PksDb {
    pub(crate) fn from_components(
        storage: Arc<dyn StorageBackend>,
        registry: Arc<PluginRegistry>,
        persist_dir: Option<std::path::PathBuf>,
    ) -> PksResult<Self> {
        Self::validate_pipeline_components()?;
        let entity_graph = Arc::new(dashmap::DashMap::new());
        let relation_graph = Arc::new(RelationGraph::new());
        // P4.R1：把 entity_graph 注入到 storage 后端，使其与 PksDb 共享同一份注册表。
        // 这样 create_table 写入的 schema 在 storage 层的 get_field_names /
        // deserialize_row_with_graph 查询中可见，修复 entity_graph 不同步问题。
        storage.inject_entity_graph(Arc::clone(&entity_graph));
        let executor = Arc::new(
            DsqpExecutor::new(Arc::clone(&storage))
                .with_entity_graph(Arc::clone(&entity_graph))
                .with_relation_graph(Arc::clone(&relation_graph))
                .with_saga_journal_dir_opt(persist_dir.clone()),
        );
        Ok(Self {
            storage,
            executor,
            entity_graph,
            relation_graph,
            persist_dir,
            registry,
            config_holder: config_holder::ConfigHolder::default(),
            table_handles: dashmap::DashMap::new(),
        })
    }

    fn validate_pipeline_components() -> PksResult<()> {
        let core = Box::new(crate::storage::pax_backend::core::PaxCore::new());
        let pipeline = PipelineBuilder::new().with_in_memory_wal().build(core);
        crate::storage::core::StorageCore::put_raw(&pipeline, b"__startup_probe__", b"ok")?;
        let _ = crate::storage::core::StorageCore::get_raw(&pipeline, b"__startup_probe__")?;
        Ok(())
    }

    /// 创建内存数据库（自研 Bitcask 引擎）
    pub fn open_memory() -> PksResult<Self> {
        PksDbBuilder::memory().build()
    }

    /// 创建持久化数据库（自动加载向量索引 + entity 定义）
    pub fn open_path(path: &std::path::Path) -> PksResult<Self> {
        let db = PksDbBuilder::persistent(path).build()?;
        vector_persist::load_vector_stores(&db.persist_dir, &db.executor);
        // P4.R1: 恢复 entity_graph + storage 注册 + AUTO_ID（reopen 后表可查、id 不覆盖）
        entity_persist::load_entity_graph(&db.persist_dir, &db.entity_graph, &db.relation_graph)?;
        let mut mx = 0u64;
        for e in db
            .entity_graph
            .iter()
            .map(|e| e.value().clone())
            .collect::<Vec<_>>()
        {
            let _ = db.storage.create_table(&e);
            if let Ok(r) = db.execute(&DsqpRequest {
                operation: crate::protocol::DsqpOperation::Select,
                table: e.table_name,
                ..Default::default()
            }) {
                mx = mx.max(
                    r.data
                        .iter()
                        .filter_map(|v| v.get("id").and_then(|x| x.as_i64()))
                        .map(|i| i as u64)
                        .max()
                        .unwrap_or(0),
                );
            }
        }
        crate::executor::recover_auto_id(mx);
        Ok(db)
    }

    /// 创建 PAX 内存数据库（PAX 存储引擎，读写都快）
    pub fn open_pax_memory() -> PksResult<Self> {
        PksDbBuilder::memory().with_engine("pax").build()
    }

    /// 创建表（注册实体）
    ///
    /// P4.R1：写入实例级 entity_graph + relation_graph，替代全局 registry。
    /// P4.R1 修复：同时持久化 entity_graph 到磁盘，reopen 时恢复。
    pub fn create_table(&self, entity: EntityDef) -> PksResult<()> {
        self.storage.create_table(&entity)?;
        // 实例级注册：entity_graph + relation_graph 同步更新
        crate::entity::register_entity(&self.entity_graph, &self.relation_graph, entity.clone());
        self.register_table_handle(entity.clone());
        self.executor.clear_plan_cache();
        // 持久化 entity_graph 到磁盘（reopen 时恢复）
        entity_persist::save_entity_graph(&self.persist_dir, &self.entity_graph)?;
        crate::protocol::audit_log::audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "create_table",
                table: &entity.table_name,
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
            },
        );
        Ok(())
    }

    /// 删除表（同时清理内存和持久化）
    ///
    /// P4.R1：删除 entity_graph 和 relation_graph 中的记录，
    /// 同时删除 schema 文件，reopen 后不会重现。
    pub fn drop_table(&self, table: &str) -> PksResult<()> {
        // Bug 修复: 检查表是否存在，删除不存在的表应该返回错误
        if !self.entity_graph.contains_key(table) {
            return Err(crate::error::PksError::TableNotFound(table.to_string()));
        }

        // 删除 storage 中的表
        self.storage.drop_table(table)?;
        // 删除内存中的 entity 和 relation
        crate::entity::remove_entity(&self.entity_graph, &self.relation_graph, table);
        self.remove_table_handle(table);
        self.executor.clear_plan_cache();
        // 删除持久化的 schema 文件
        entity_persist::delete_entity_schema(&self.persist_dir, table);
        crate::protocol::audit_log::audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "drop_table",
                table,
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
            },
        );
        Ok(())
    }

    /// 清空所有表的 schema（批量重置）
    ///
    /// 用途：
    /// - 测试 tearDown：测试结束后重置实例，避免 schema 残留污染下一个测试
    /// - 实例重置：运维场景下需要清空所有表定义重新初始化
    ///
    /// 注意：此操作不可逆，调用前必须确认不再需要这些 schema。
    /// 仅清理 schema 定义，不清理表数据（数据由 storage 层独立管理）。
    pub fn clear_all_schemas(&self) {
        // 清空内存注册表（entity_graph + relation_graph）
        // 清空内存注册表（entity_graph + relation_graph）
        crate::entity::clear_entities(&self.entity_graph, &self.relation_graph);
        self.executor.clear_plan_cache();
        // 清空持久化的 schema 目录
        entity_persist::clear_entity_schemas(&self.persist_dir);
        crate::protocol::audit_log::audit(
            "system",
            crate::protocol::audit_log::AuditInput {
                operation: "clear_all_schemas",
                table: "*",
                filters: &std::collections::HashMap::new(),
                result: "success",
                rows_affected: 0,
                trace_id: None,
                ip: None,
            },
        );
    }

    /// 执行 DSQP 请求
    pub fn execute(&self, request: &DsqpRequest) -> PksResult<crate::protocol::DsqpResponse> {
        self.executor.execute(request)
    }

    /// 批量执行 DSQP 请求
    pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<crate::protocol::DsqpResponse> {
        self.executor.execute_batch(requests)
    }

    /// 获取缓存统计
    pub fn cache_stats(&self) -> crate::cache::CacheStats {
        crate::cache::stats()
    }

    /// 清空缓存
    pub fn clear_cache(&self) {
        crate::cache::clear();
    }

    /// 列出本实例已注册的所有实体表名（实例隔离，Plan 6 P6.R19）
    pub fn list_tables(&self) -> Vec<String> {
        self.entity_graph.iter().map(|r| r.key().clone()).collect()
    }

    /// 获取本实例已注册的实体定义（实例隔离，P4.R1）
    ///
    /// 返回 clone 而非 Ref，避免跨 PksDb 边界持有 DashMap 读锁。
    pub fn get_entity(&self, table: &str) -> Option<EntityDef> {
        self.entity_graph.get(table).map(|r| r.clone())
    }

    /// 获取底层存储后端引用（供基准测试直接测试存储层）
    pub fn storage(&self) -> Arc<dyn StorageBackend> {
        Arc::clone(&self.storage)
    }

    /// 获取插件注册中心引用（Plan 6）
    pub fn registry(&self) -> Arc<PluginRegistry> {
        Arc::clone(&self.registry)
    }

    /// 获取实体注册表引用（供测试和 executor 共享）
    pub fn entity_graph(&self) -> Arc<dashmap::DashMap<String, EntityDef>> {
        Arc::clone(&self.entity_graph)
    }

    /// 手动刷盘（KV 刷盘 + 向量索引持久化）
    pub fn flush(&self) -> PksResult<()> {
        self.storage.flush()?;
        vector_persist::save_vector_stores(&self.persist_dir, &self.executor)?;
        Ok(())
    }

    /// 备份数据库（KV 刷盘 + 向量索引快照导出）
    pub fn backup(&self, path: &str) -> PksResult<crate::protocol::DsqpResponse> {
        let request = crate::protocol::DsqpRequest {
            operation: crate::protocol::DsqpOperation::Backup,
            backup_path: Some(path.to_string()),
            ..Default::default()
        };
        let executor = DsqpExecutor::new(Arc::clone(&self.storage))
            .with_entity_graph(Arc::clone(&self.entity_graph))
            .with_relation_graph(Arc::clone(&self.relation_graph));
        executor.execute(&request)
    }

    /// 从备份恢复数据库（向量索引重建）
    pub fn restore(&self, path: &str) -> PksResult<crate::protocol::DsqpResponse> {
        let request = crate::protocol::DsqpRequest {
            operation: crate::protocol::DsqpOperation::Restore,
            backup_path: Some(path.to_string()),
            ..Default::default()
        };
        let executor = DsqpExecutor::new(Arc::clone(&self.storage))
            .with_entity_graph(Arc::clone(&self.entity_graph))
            .with_relation_graph(Arc::clone(&self.relation_graph));
        executor.execute(&request)
    }

    /// 异步执行 DSQP 请求（通过 spawn_blocking 避免阻塞 tokio 运行时）
    pub async fn execute_async(
        &self,
        request: DsqpRequest,
    ) -> PksResult<crate::protocol::DsqpResponse> {
        let storage = Arc::clone(&self.storage);
        let entity_graph = Arc::clone(&self.entity_graph);
        let relation_graph = Arc::clone(&self.relation_graph);
        tokio::task::spawn_blocking(move || {
            let executor = DsqpExecutor::new(storage)
                .with_entity_graph(entity_graph)
                .with_relation_graph(relation_graph);
            executor.execute(&request)
        })
        .await
        .unwrap_or_else(|e| {
            Err(crate::error::PksError::DatabaseError(format!(
                "异步执行失败: {}",
                e
            )))
        })
    }

    /// 异步批量执行（每个请求独立 spawn_blocking，真正并行）
    pub async fn execute_batch_async(
        &self,
        requests: Vec<DsqpRequest>,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let storage = Arc::clone(&self.storage);
        let entity_graph = Arc::clone(&self.entity_graph);
        let relation_graph = Arc::clone(&self.relation_graph);
        let mut join_set = JoinSet::new();
        let total = requests.len();

        for (idx, req) in requests.into_iter().enumerate() {
            let storage = Arc::clone(&storage);
            let eg = Arc::clone(&entity_graph);
            let rg = Arc::clone(&relation_graph);
            join_set.spawn_blocking(move || {
                let executor = DsqpExecutor::new(storage)
                    .with_entity_graph(eg)
                    .with_relation_graph(rg);
                let resp = executor
                    .execute(&req)
                    .unwrap_or_else(|e| Self::error_response(&req, e));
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
    async fn collect_batch_results(
        join_set: &mut JoinSet<(usize, crate::protocol::DsqpResponse)>,
        expected: usize,
    ) -> Vec<crate::protocol::DsqpResponse> {
        let mut indexed: Vec<(usize, crate::protocol::DsqpResponse)> = Vec::with_capacity(expected);

        while let Some(res) = join_set.join_next().await {
            match res {
                Ok(r) => indexed.push(r),
                Err(e) => {
                    tracing::error!("批量执行任务失败: {}", e);
                    indexed.push((
                        expected,
                        crate::protocol::DsqpResponse {
                            status: "error".into(),
                            data: vec![],
                            total: None,
                            operation: "unknown".into(),
                            table: String::new(),
                            error: Some(format!("任务执行异常: {}", e)),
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
        let storage = Arc::clone(&self.storage);
        let entity_graph = Arc::clone(&self.entity_graph);
        let relation_graph = Arc::clone(&self.relation_graph);
        tokio::task::spawn_blocking(move || {
            let executor = DsqpExecutor::new(storage)
                .with_entity_graph(entity_graph)
                .with_relation_graph(relation_graph);
            executor.execute_batch_transaction(&batch)
        })
        .await
        .unwrap_or_else(|e| {
            Err(crate::error::PksError::DatabaseError(format!(
                "异步事务执行失败: {}",
                e
            )))
        })
    }
}

impl Drop for PksDb {
    fn drop(&mut self) {
        // B56: flush 失败必须记录日志，防止运维无法感知静默丢数据
        if let Err(e) = self.flush() {
            tracing::error!(error = %e, "B56: PksDb drop flush 失败，可能丢数据");
        }
        // B46: 显式关闭全局后台线程（TTL worker 是全局单例，不会被 Arc 引用计数释放）
        // GC worker / WAL 由 storage 内部管理，Arc 归零时自然 Drop
        crate::storage::ttl::shutdown();
    }
}
