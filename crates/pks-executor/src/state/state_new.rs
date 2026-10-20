use super::*;

impl DsqpExecutor {
    /// 创建新的执行器实例
    ///
    /// # Panics
    ///
    /// crypto-gm feature 启用且 `CryptoGuard::from_env()` 返回 Err 时 panic
    /// （B2 策略：加密配置非法禁止静默降级为禁用态——fail-fast 优于带病运行）。
    pub fn new(storage: Arc<dyn StorageBackend>) -> Self {
        let storage_for_policy = Arc::clone(&storage);
        Self {
            storage,
            entity_graph: Arc::new(DashMap::new()),
            relation_graph: Arc::new(RelationGraph::new()),
            instance_id: EXECUTOR_INSTANCE_ID.fetch_add(1, Ordering::Relaxed),
            max_limit: 10_000,
            // 单次查询最多扫描 100 万行（覆盖合理聚合场景，挡住全表扫描 DoS）
            max_scan_rows: 1_000_000,
            vector_stores: {
                #[cfg(feature = "vector-search")]
                {
                    RwLock::new(HashMap::new())
                }
                #[cfg(not(feature = "vector-search"))]
                {
                    
                }
            },
            text_indexes: {
                #[cfg(feature = "fulltext")]
                {
                    RwLock::new(HashMap::new())
                }
                #[cfg(not(feature = "fulltext"))]
                {
                    
                }
            },
            dedup_indexes: RwLock::new(HashMap::new()),
            graph_indexes: {
                #[cfg(feature = "graph")]
                {
                    RwLock::new(HashMap::new())
                }
                #[cfg(not(feature = "graph"))]
                {
                    
                }
            },
            alt_indexes: {
                #[cfg(feature = "learned-index")]
                {
                    RwLock::new(AltIndexManager::new())
                }
                #[cfg(not(feature = "learned-index"))]
                {
                    
                }
            },
            camal_tuners: RwLock::new(HashMap::new()),
            idempotency_cache: Arc::new(crate::protocol::IdempotencyCache::with_defaults()),
            index_rebuild_lock: RwLock::new(()),
            kg_graphs: {
                #[cfg(feature = "graph")]
                {
                    RwLock::new(KgManager::new())
                }
                #[cfg(not(feature = "graph"))]
                {
                    
                }
            },
            graph_rag_engines: {
                #[cfg(feature = "graph")]
                {
                    RwLock::new(HashMap::new())
                }
                #[cfg(not(feature = "graph"))]
                {
                    
                }
            },
            columnar_tables: RwLock::new(ColumnarManager::new()),
            embed_manager: {
                #[cfg(feature = "ai-native")]
                {
                    RwLock::new(crate::storage::auto_embed::AutoEmbedManager::new_dummy(256))
                }
                #[cfg(not(feature = "ai-native"))]
                {
                    
                }
            },
            embed_config: {
                #[cfg(feature = "ai-native")]
                {
                    RwLock::new(crate::storage::auto_embed::EmbedConfig::default())
                }
                #[cfg(not(feature = "ai-native"))]
                {
                    
                }
            },
            txn_start_times: RwLock::new(HashMap::new()),
            default_isolation_level: RwLock::new(pks_common::backend_utils::IsolationLevel::default()),
            txn_finalized: RwLock::new(HashMap::new()),
            diskann_indices: {
                #[cfg(feature = "vector-search")]
                {
                    RwLock::new(HashMap::new())
                }
                #[cfg(not(feature = "vector-search"))]
                {
                    
                }
            },
            learning_state: {
                #[cfg(feature = "vector-search")]
                {
                    crate::learning::TableLearningState::new()
                }
                #[cfg(not(feature = "vector-search"))]
                {
                    
                }
            },
            metrics: crate::monitoring::MonitoringSystem::new(
                crate::monitoring::MonitoringConfig {
                    enable_logging: false,
                    ..Default::default()
                },
            ),
            plan_cache: Arc::new(crate::cache::PlanCache::new(512)),
            // 下一代 Region 架构：默认 None，PksDb 注入 bitcask 转换后的 RegionManager
            region_mgr: None,
            // F6: 默认创建独立 CacheManager；PksDb 会通过 with_cache_manager 注入共享实例。
            cache_manager: Arc::new(crate::cache::CacheManager::with_defaults()),
            gsi: parking_lot::RwLock::new(
                crate::storage::secondary_index::GlobalSecondaryIndex::new(),
            ),
            sql_indexes: crate::sql_index::SqlIndexStore::new(),
            observers: Arc::new(crate::storage::observer::ObserverSystem::new()),
            adaptive_router: {
                #[cfg(feature = "learned-index")]
                {
                    RwLock::new(AdaptiveRouter::new())
                }
                #[cfg(not(feature = "learned-index"))]
                {
                    
                }
            },
            change_bus: ChangeBus::new(),
            approx_cache: {
                #[cfg(feature = "approx-query")]
                {
                    ApproxQueryCache::new()
                }
                #[cfg(not(feature = "approx-query"))]
                {
                    
                }
            },
            zset_view: RwLock::new(ZSetView::new()),
            saga_journal_dir: None,
            persist_dir: None,
            sandbox: std::sync::Mutex::new(crate::storage::sandbox::SandboxRegistry::new()),
            crypto_guard: std::sync::Mutex::new({
                // fail-fast：见 DsqpExecutor::new 的 # Panics 说明
                #[cfg(feature = "crypto-gm")]
                {
                    #[allow(clippy::expect_used)] // B2 拍板：加密配置非法须 fail-fast，禁止静默降级
                    crate::storage::crypto_guard::CryptoGuard::from_env()
                        .expect("B2: invalid CryptoGuard configuration; silent degradation to disabled state is forbidden")
                }
                #[cfg(not(feature = "crypto-gm"))]
                {
                    None
                }
            }),
            last_integrity_hash: std::sync::RwLock::new([0u8; 32]),
            hook_registry: None,
            // Plan 23 S23.0：默认未启用授权（非破坏）；HTTP/gRPC 边界通过 with_authorizer 注入
            authorizer: None,
            // S-3 修复：默认创建独立TtlManager；PksDb会通过with_ttl_manager注入共享实例
            ttl_manager: Arc::new(crate::storage::ttl::TtlManager::new()),
            // D1：默认独立 AuditLogManager；PksDb 通过 with_audit_manager 注入共享实例
            audit_manager: Arc::new(crate::protocol::audit_log::AuditLogManager::new()),
            // L2 RLS：默认空配置（不启用）；builder/config 通过 with_rls_config 注入
            rls_config: crate::auth::RlsConfig::new(),
            // L2 列级安全：默认空策略（不启用，所有列对所有角色可见）
            column_security: crate::auth::ColumnSecurity::permissive(),
            // 自适应缓存追踪器：默认空，dispatch_post 自动喂入查询模式数据
            query_tracker: parking_lot::Mutex::new(
                crate::storage::adaptive_cache::QueryTracker::new(),
            ),
            // D3：默认独立 MaterializedViewManager；PksDb 通过 with_view_manager 注入共享实例
            view_manager: {
                #[cfg(feature = "mat-view")]
                {
                    Arc::new(crate::storage::materialized_view::MaterializedViewManager::new())
                }
                #[cfg(not(feature = "mat-view"))]
                {
                    
                }
            },
            // D3：默认独立 CamalParamsCache；PksDb 通过 with_camal_cache 注入并同步到存储层
            camal_cache: Arc::new(crate::storage::camal_tuner::CamalParamsCache::new()),
            // v5.0：初始化空的索引插件表（R-Tree 由 PksDb 注入或按需注册）
            #[cfg(feature = "spatial")]
            index_plugins: RwLock::new(HashMap::new()),
            #[cfg(feature = "spatial")]
            built_indices: RwLock::new(HashMap::new()),
            #[cfg(not(feature = "spatial"))]
            index_plugins: (),
            #[cfg(not(feature = "spatial"))]
            built_indices: (),
            // 并发隔离基础设施：默认独立实例；PksDb 通过 with_table_locks/
            // with_table_generations 注入共享 Arc，确保衍生 executor 锁一致。
            table_locks: Arc::new(DashMap::new()),
            table_generations: Arc::new(DashMap::new()),
            txn_write_guards: parking_lot::Mutex::new(HashMap::new()),
            held_write_tables: RwLock::new(HashMap::new()),
            wait_for: dashmap::DashMap::new(),
            txn_workspace: parking_lot::Mutex::new(HashMap::new()),
            txn_savepoints: parking_lot::Mutex::new(HashMap::new()),
            read_only: std::sync::atomic::AtomicBool::new(false),
            cdc_manager: {
                #[cfg(feature = "distributed")]
                {
                    None
                }
                #[cfg(not(feature = "distributed"))]
                {
                    
                }
            },
            cluster_scaler: {
                #[cfg(feature = "distributed")]
                {
                    None
                }
                #[cfg(not(feature = "distributed"))]
                {
                    
                }
            },
            // 🟡-2: per-table auto_id 计数器初始化为空（首次使用时按需创建）
            auto_id_table: Arc::new(DashMap::new()),
            // TXN_ID_COUNTER 迁移：实例级 txn_id 计数器，替代进程级 static。
            // 非分布式模式下 next_txn_id() 使用此字段；分布式模式由 HLC 接管。
            txn_id_counter: AtomicU64::new(1),
            // Plan37 S1：意图闸门默认实例（零配置；S3 admin 双通道可换 verifier）。
            intent_gate: crate::intent_gate::IntentGate::new(),
            // Plan37 S1：策略查询缓存（共享 storage；get 对表不存在等退化）。
            intent_policy_store: crate::intent_gate::policy::IntentPolicyStore::new(storage_for_policy),
            // v1.6 S3：admin 双通道开关（默认 false；由 PksDb::from_components 设置）。
            admin_enabled: false,
        }
    }
}
