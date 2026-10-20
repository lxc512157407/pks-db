use super::*;
impl PksDb {
    /// 12 参是完整装配面（distributed feature 再增 shared_wal/cxl_pool），合并 struct 会打乱既有调用点。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_components(
        storage: Arc<dyn StorageBackend>,
        registry: Arc<PluginRegistry>,
        persist_dir: Option<std::path::PathBuf>,
        audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>,
        #[cfg(feature = "distributed")] shared_wal: Option<
            Arc<dyn crate::distributed::shared_wal::SharedWal>,
        >,
        #[cfg(all(feature = "distributed", feature = "experimental-cxl"))] cxl_pool: Option<
            Arc<crate::distributed::cxl_memory::CxlMemoryPool>,
        >,
        #[cfg(feature = "distributed")] cdc_manager: Option<
            Arc<crate::distributed::cdc::DistributedCdcManager>,
        >,
        #[cfg(feature = "distributed")] cluster_scaler: Option<
            Arc<crate::distributed::scaler::ClusterScaler>,
        >,
        #[cfg(feature = "distributed")] compute_node: Option<
            Arc<crate::distributed::stateless_compute::StatelessComputeNode>,
        >,
        role_registry: Option<Arc<crate::auth::rbac::RoleRegistry>>,
        sql_policy_registry: Option<Arc<crate::auth::SqlPolicyRegistry>>,
        hook_registry: Option<Arc<crate::hooks::HookRegistry>>,
        admin_enabled: bool,
    ) -> PksResult<Self> {
        let entity_graph = Arc::new(dashmap::DashMap::new());
        let relation_graph = Arc::new(RelationGraph::new());
        // P4.R1：把 entity_graph 注入到 storage 后端，使其与 PksDb 共享同一份注册表。
        // 这样 create_table 写入的 schema 在 storage 层的 get_field_names /
        // deserialize_row_with_graph 查询中可见，修复 entity_graph 不同步问题。
        storage.inject_entity_graph(Arc::clone(&entity_graph));
        // 审计表 schema 补注册（幂等）：builder 路径 attach_storage 用临时 graph
        // （writer/恢复链只需 storage），但 executor 的表存在性校验与 DSQP Select
        // 走这里的真实 entity_graph——不补注册则 Select __audit_log 报
        // TableNotFound（open_with_config 路径已注册，此处幂等无害）。
        {
            use crate::protocol::audit_table::ensure_audit_log_table;
            if let Err(e) = ensure_audit_log_table(&storage, &entity_graph, &relation_graph) {
                tracing::warn!(error = %e, "audit table schema registration failed, Select __audit_log unavailable");
            }
        }
        // 下一代 Region 架构：从 BitcaskBackend 提取 RegionManager 视图，注入 executor
        // 供 planner_core::plan() 做 ZoneMap/Bloom 裁剪（Breaking Change 入口）。
        let region_mgr = storage
            .as_any()
            .downcast_ref::<crate::storage::bitcask_backend::open::BitcaskBackend>()
            .map(|bb| {
                let bitcask_metas = bb.engine.regions.region_metas();
                Arc::new(crate::storage::region::RegionManager::from_bitcask_metas(
                    bitcask_metas,
                ))
            });
        // F6: 创建唯一的实例级 CacheManager，同时注入 executor 与 PksDb，
        // 确保主执行器与衍生执行器（async/backup/restore）共享同一份结果缓存。
        let cache_manager = Arc::new(CacheManager::with_defaults());
        // S-3 修复：创建实例级TTL管理器
        let ttl_manager = Arc::new(TtlManager::new());
        // D1：实例级审计管理器已由调用方（PksDbBuilder.build 内 attach_storage /
        // open_with_config）创建并 attach storage。
        // 此处直接使用，保证 hook 与 executor 共享同一实例。
        // D3：实例级物化视图管理器（替代全局 GLOBAL_VIEW_MANAGER）
        #[cfg(feature = "mat-view")]
        let view_manager =
            Arc::new(crate::storage::materialized_view::MaterializedViewManager::new());
        // D3：实例级 CAMAL 调优缓存（替代全局 GLOBAL_CAMAL_CACHE），同步注入存储层
        let camal_cache = Arc::new(crate::storage::camal_tuner::CamalParamsCache::new());
        storage.set_camal_cache(Arc::clone(&camal_cache));
        // 并发隔离基础设施：共享表锁 map（PK TOCTOU + 脏读 2PL）与表版本号 map（缓存
        // fencing）。主执行器与衍生执行器必须共享同一份，否则并发写跨执行器不互斥。
        let table_locks = Arc::new(dashmap::DashMap::new());
        let table_generations = Arc::new(dashmap::DashMap::new());
        let executor = DsqpExecutor::new(Arc::clone(&storage))
            .with_entity_graph(Arc::clone(&entity_graph))
            .with_relation_graph(Arc::clone(&relation_graph))
            .with_region_manager(region_mgr)
            .with_cache_manager(Arc::clone(&cache_manager))
            .with_ttl_manager(Arc::clone(&ttl_manager))
            .with_audit_manager(audit_manager)
            .with_admin_enabled(admin_enabled);
        #[cfg(feature = "mat-view")]
        let executor = executor.with_view_manager(view_manager);
        // D6/D9：注入 cdc_manager 和 cluster_scaler（在 Arc 包裹前）
        #[cfg(feature = "distributed")]
        let executor = executor
            .with_cdc_manager(cdc_manager.clone())
            .with_cluster_scaler(cluster_scaler.clone());
        let executor = executor
            .with_camal_cache(camal_cache)
            .with_table_locks(Arc::clone(&table_locks))
            .with_table_generations(Arc::clone(&table_generations))
            .with_saga_journal_dir_opt(persist_dir.clone())
            .with_persist_dir(persist_dir.clone());
        // F1 修复（🔴-17.6/18.116 收尾）：builder 构造的 HookRegistry 注入 executor
        // dispatch 写路径——AuthzHook/FreshnessHook/OwnershipGateHook 在 WAL 前
        // 闸门触发 + on_access 访问记录。非分布式形态此前 registry 建而不接
        // （47c1fd78〔sha 验伪 2026-09-18〕 拆线遗留），闸门对嵌入式/C/S 写路径静默失效。
        let executor = match &hook_registry {
            Some(reg) => executor.with_hook_registry(Arc::clone(reg)),
            None => executor,
        };
        let executor = Arc::new(
            executor
                // Plan 23 S23.1：注入 RBAC 授权器（fail-closed 默认，仅超管理员放行）
                .with_authorizer(Arc::new(crate::auth::rbac::RbacAuthorizer::new(
                    role_registry
                        .clone()
                        .unwrap_or_else(|| Arc::new(crate::auth::RoleRegistry::default())),
                ))),
        );
        Ok(Self {
            storage,
            executor,
            entity_graph,
            relation_graph,
            views: Arc::new(dashmap::DashMap::new()),
            triggers: Arc::new(dashmap::DashMap::new()),
            generated_columns: Arc::new(dashmap::DashMap::new()),
            sequences: Arc::new(dashmap::DashMap::new()),
            table_stats: Arc::new(dashmap::DashMap::new()),
            schema_lock: Arc::new(parking_lot::Mutex::new(())),
            persist_dir,
            registry,
            config_holder: config_holder::ConfigHolder::default(),
            table_handles: dashmap::DashMap::new(),
            localizing: dashmap::DashSet::new(),
            cache_manager,
            ttl_manager,
            #[cfg(feature = "datafusion-integration")]
            sql_txn_registry_slot: std::sync::OnceLock::new(),
            #[cfg(feature = "datafusion-integration")]
            sql_schema_registry_slot: std::sync::OnceLock::new(),
            #[cfg(feature = "datafusion-integration")]
            sql_type_registry_slot: std::sync::OnceLock::new(),
            #[cfg(feature = "distributed")]
            distributed: None,
            #[cfg(feature = "distributed")]
            shared_wal,
            #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
            cxl_pool,
            #[cfg(feature = "distributed")]
            cdc_manager,
            #[cfg(feature = "distributed")]
            cluster_scaler,
            #[cfg(feature = "distributed")]
            compute_node,
            hook_registry,
            instance_id: crate::next_instance_id(),
            role_registry: role_registry
                .unwrap_or_else(|| Arc::new(crate::auth::RoleRegistry::default())),
            sql_policy_registry: sql_policy_registry
                .unwrap_or_else(|| Arc::new(crate::auth::SqlPolicyRegistry::new())),
            admin_enabled,
        })
    }

    /// 创建内存数据库（自研 Bitcask 引擎）
    pub fn open_memory() -> PksResult<Self> {
        PksDbBuilder::memory().build()
    }

    /// 创建持久化数据库（自动加载向量索引 + entity 定义）
    pub fn open_path(path: &std::path::Path) -> PksResult<Self> {
        let db = PksDbBuilder::persistent(path).build()?;
        // F8/F18: 恢复逻辑提取为 recover_from_disk，与 open_with_config 共用，
        // 杜绝「两条打开路径恢复行为不对等」。
        db.recover_from_disk()?;
        Ok(db)
    }

    /// plan36 S2：`open_path` 的 lazy 变体——`PaxBackend::open_path_lazy` 开库
    /// （数据块不驻留，扫描按需解压）+ 完整 `recover_from_disk`（entity_graph /
    /// 向量索引 / AUTO_ID）。注意 builder 直连工厂的调用方不会自动 recovery——
    /// entity_graph 为空时 DataFusion catalog 查不到任何表（SF=0.01 实测），
    /// 走本入口避免该坑。
    pub fn open_path_lazy(path: &std::path::Path) -> PksResult<Self> {
        let db = PksDbBuilder::persistent(path)
            .with_pax_lazy_open()
            .build()?;
        db.recover_from_disk()?;
        Ok(db)
    }

    /// plan64 切片6c（只读副本形态）：只读打开持久化目录。
    ///
    /// 恢复面与 open_path 完全一致（catalog/索引/AUTO_ID），差别是 executor
    /// 置 read_only 标志——dispatch 入口拒绝全部写/事务/管理操作（数据面
    /// 只读），用于：灾备副本、分析型只读分流、生产快照诊断。SQL 门的
    /// SELECT 路由照常（DF 读 storage），DDL/DML 在 executor 层统一拒绝。
    pub fn open_readonly(path: &std::path::Path) -> PksResult<Self> {
        let db = Self::open_path_lazy(path)?;
        db.set_read_only(true);
        Ok(db)
    }

    /// 只读标志运行期设置（`open_readonly` 内部用；单向设计——置 true 后
    /// 无公开面改回 false，副本升级主库 = 重启进程走 open_path，防误改）。
    pub fn set_read_only(&self, value: bool) {
        self.executor
            .set_read_only_flag(value);
    }

    /// 从持久化目录恢复向量索引 / entity_graph / storage 表注册 / AUTO_ID。
    ///
    /// F8/F18: `open_path` 与 `open_with_config` 共用此方法，保证两条打开路径的
    /// 恢复行为完全对等（此前 open_with_config 完全缺失恢复 → 表丢失、AUTO_ID 归零覆盖既有数据）。
    pub(crate) fn recover_from_disk(&self) -> PksResult<()> {
        // F9: load_vector_stores 内部失败现已记录日志，不阻塞启动
        // ⚠️ 已知一致性局限（AI 原生 Code Review 记录）：`.pksv` 仅在显式 flush/shutdown
        // 落盘，不在 commit 链路内；崩溃未 flush 时向量会与已提交行不一致（丢失/陈旧）。
        // 根本修复需 `$vector` 随行持久化（耐久写路径 values_to_compact 只投影 schema
        // 字段，`$vector` 非 schema 列 → 当前不落盘），属存储层改动，单独立项。
        #[cfg(feature = "vector-search")]
        vector_persist::load_vector_stores(&self.persist_dir, &self.executor);
        // BATCH-42-🔴-1：学习态恢复（宪法红线 4；失败保持冷启动不阻塞启动）
        learning_persist::load_learning_state(&self.persist_dir, &self.executor);
        // P4.R1: 恢复 entity_graph + storage 注册 + AUTO_ID（reopen 后表可查、id 不覆盖）
        crate::executor::entity_persist::load_entity_graph(
            &self.persist_dir,
            &self.entity_graph,
            &self.relation_graph,
        )?;
        // 2026-09-29：恢复视图注册表（CREATE VIEW 持久化）。落 views.json；
        // 恢复后 PksSessionContext 建会话时据此重注册进 DF catalog。
        crate::executor::entity_persist::load_views(&self.persist_dir, &self.views);
        // G-08：恢复触发器 DDL 注册表（CREATE TRIGGER 持久化）。落 triggers.json；
        // 恢复后 router 首次 route 时逐条重放 DDL 重注册进运行期 TRIGGERS 目录。
        crate::executor::entity_persist::load_triggers(&self.persist_dir, &self.triggers);
        // G-10：恢复生成列注册表（GENERATED ALWAYS AS (expr) 定义持久化）。
        // 落 generated_columns.json；恢复后 router 首次 route 时重注册进
        // 运行期 GENERATED_COLUMNS 目录（纯内存操作）。
        crate::executor::entity_persist::load_generated_columns(
            &self.persist_dir,
            &self.generated_columns,
        );
        // 恢复 SEQUENCE 注册表（#9 可编程性子项）：落 sequences.json，
        // 使 nextval() 跨重启不回退。
        self.load_sequences();
        self.load_table_stats();

        let path = match self.persist_dir.as_ref() {
            Some(p) => p.as_path(),
            None => return Ok(()),
        };

        // 🟡-2 修复：per-table auto_id 恢复。
        // 优先从持久化文件加载每张表的 max_id；文件不存在才 per-table 全表扫描。
        let auto_id_loaded = crate::executor::load_auto_id_from_file(&self.executor, path);
        if auto_id_loaded {
            tracing::debug!("per-table AUTO_ID restored from auto_id.dat");
        }

        let entities: Vec<_> = self
            .entity_graph
            .iter()
            .map(|e| e.value().clone())
            .collect();
        // CR-2026-09-08-P14d：分布式形态下 build 期恢复的 storage 层建表跳过——
        // self.storage 是 RemoteShardBackend（集群写），build 期集群尚未就绪
        //（多数派不可达）会 "未达多数派" 拒绝使 build 失败。schema 一致性由
        // DDL 的 Raft 复制语义保证；本节点 namespace 已在磁盘（Pax reopen 自恢复）。
        // entity_graph / AUTO_ID 恢复照常执行。
        #[cfg(feature = "distributed")]
        let distributed_skip_storage = self.distributed.is_some();
        #[cfg(not(feature = "distributed"))]
        let distributed_skip_storage = false;
        for e in &entities {
            if distributed_skip_storage {
                continue;
            }
            // F1: create_table 恢复时，Bitcask 后端对已注册表返回 ValidationError（正常恢复），
            // 此类错误容忍；其他真实错误（IO/损坏）必须传播，否则 entity_graph 有表而 storage 无注册。
            match self.storage.create_table(e) {
                Ok(()) => {}
                // 已注册，正常恢复路径（bitcask 侧 schema 从 journal 恢复先行，
                // PaxBackend.tables 的半注册补齐由 PaxBackend::create_table__shell
                // 的 already-exists 容忍分支处理——G-10 reopen 修复）。
                Err(crate::error::PksError::ValidationError(_)) => {}
                Err(e) => return Err(e),
            }
            // 仅在 auto_id 文件未加载成功时，per-table 全表扫描取 max(id) 恢复该表计数器
            if !auto_id_loaded
                && let Ok(r) = self.execute(&DsqpRequest {
                    operation: crate::protocol::DsqpOperation::Select,
                    table: e.table_name.clone(),
                    ..Default::default()
                })
            {
                let table_max = r
                    .data
                    .iter()
                    .filter_map(|v| v.get("id").and_then(|x| x.as_i64()))
                    .map(|i| i as u64)
                    .max()
                    .unwrap_or(0);
                self.executor
                    .recover_auto_id_for_table(&e.table_name, table_max);
            }
        }
        // 如果文件不存在，用扫描结果持久化 per-table auto_id（下次启动走快路径）
        if !auto_id_loaded {
            // F10: 持久化失败不再静默吞掉 —— AUTO_ID 丢失会导致重启后覆盖既有数据。
            crate::executor::save_auto_id_to_file(&self.executor, path).map_err(|e| {
                crate::error::PksError::IoError(format!("failed to persist auto_id.dat: {}", e))
            })?;
        }
        // AI 原生一致性修复：全文（BM25）索引纯内存、零持久化，重启后静默为空 →
        // `SELECT ... WHERE text MATCH 'x'` 全表漏召回（用户无感的数据丢失）。
        // 文本列是 schema 字段（耐久行里有值），故可在此以耐久行为权威真值重建。
        // 必须置于 entity_graph 加载 + 各表 storage 注册之后，否则为空表清单空转。
        self.executor.rebuild_text_indexes_on_recover();
        // 选项 A 终态：向量随行耐久落盘于 Row.system_values，重启后从耐久行重建 HNSW。
        // `.pksv` 不再是正确性依赖，仅作可选检查点加速（见 docs/design/vector-durability.md）。
        self.executor.rebuild_vector_indexes_on_recover();
        Ok(())
    }

    /// 创建 PAX 内存数据库（PAX 存储引擎，读写都快）
    pub fn open_pax_memory() -> PksResult<Self> {
        PksDbBuilder::memory().with_engine("pax").build()
    }
}
