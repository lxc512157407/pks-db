use super::*;
impl DsqpExecutor {
    /// 注入共享实体注册表（构造器模式，Plan 4 P4.R1 实例隔离）
    ///
    /// PksDb 持有唯一的 `entity_graph`，所有通过 `new()` 衍生的执行器
    /// （backup / restore / async 路径）必须调用此方法绑定同一份引用，
    /// 否则该执行器将使用自带的空注册表，导致 `verify_entity_table` 全部失败。
    pub fn with_entity_graph(mut self, entity_graph: Arc<DashMap<String, EntityDef>>) -> Self {
        self.entity_graph = entity_graph;
        self
    }

    /// 注入共享关系图实例（构造器模式，Plan 4 P4.R1 实例隔离）
    pub fn with_relation_graph(mut self, relation_graph: Arc<RelationGraph>) -> Self {
        self.relation_graph = relation_graph;
        self
    }

    /// v1.6 S3：注入 admin 双通道开关（DSQP Admin + MCP admin 工具）。
    pub fn with_admin_enabled(mut self, enabled: bool) -> Self {
        self.admin_enabled = enabled;
        self
    }

    /// 注入共享 CacheManager（构造器模式，F6 实例级缓存隔离）
    ///
    /// PksDb 持有唯一的 `CacheManager`，所有衍生执行器（backup/restore/async）
    /// 必须调用此方法绑定同一份 Arc，否则结果缓存不共享、DDL 失效跨执行器漏失效。
    pub fn with_cache_manager(mut self, cache_manager: Arc<crate::cache::CacheManager>) -> Self {
        self.cache_manager = cache_manager;
        self
    }

    /// 注入共享TtlManager（构造器模式，S-3 实例级TTL隔离）
    ///
    /// PksDb 持有唯一的 `TtlManager`，所有衍生执行器（backup/restore/async）
    /// 必须调用此方法绑定同一份 Arc，否则TTL状态不共享、过期清理不一致。
    pub fn with_ttl_manager(mut self, ttl_manager: Arc<crate::storage::ttl::TtlManager>) -> Self {
        self.ttl_manager = ttl_manager;
        self
    }

    /// 注入共享 AuditLogManager（构造器模式，D1 实例级审计隔离）
    ///
    /// PksDb 持有唯一的 `AuditLogManager`，所有衍生执行器（backup/restore/async）
    /// 必须调用此方法绑定同一份 Arc，否则审计日志跨执行器不共享、多实例串扰。
    pub fn with_audit_manager(
        mut self,
        audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>,
    ) -> Self {
        self.audit_manager = audit_manager;
        self
    }

    /// 注入 RLS 配置（构造器模式）。启用后 executor 的 extract_table_filters
    /// 自动按当前 Principal.tenant_id 注入行过滤条件，越权（传别人 tenant_id）拒绝。
    pub fn with_rls_config(mut self, config: crate::auth::RlsConfig) -> Self {
        self.rls_config = config;
        self
    }

    /// 注入列级安全策略（构造器模式）。启用后 executor 的 SELECT 响应自动
    /// 按当前 Principal 角色移除不可见列（等保/GDPR 场景）。
    ///
    /// plan40 RLS 读侧迁出：策略经 `ColumnSecurityHook`（on_result）生效，
    /// select 主路径不再直调 `filter_response`。非空策略时若无 registry
    /// 则就地建一个（仅挂本钩子）；空策略跳过注册（零成本等价）。
    pub fn with_column_security(mut self, security: crate::auth::ColumnSecurity) -> Self {
        if !security.is_permissive() {
            let hook = std::sync::Arc::new(
                crate::column_security_hook::ColumnSecurityHook::new(security.clone()),
            );
            match self.hook_registry.take() {
                Some(reg) => {
                    reg.register(hook);
                    self.hook_registry = Some(reg);
                }
                None => {
                    let reg = std::sync::Arc::new(crate::hooks::HookRegistry::new());
                    reg.register(hook);
                    self.hook_registry = Some(reg);
                }
            }
        }
        self.column_security = security.clone();
        // P0-X2：同时写入进程级策略，供跨 crate 的 CTAS 物化路径
        // （pks-datafusion Router，不持有 executor）复用同一策略裁定需丢弃源列。
        crate::auth::column_security::set_global_column_security(security);
        self
    }

    /// 注入授权器（构造器模式，Plan 23 S23.0）
    ///
    /// `None`（默认）= 未启用授权，所有请求放行（仅沙箱生效，向后兼容）。
    /// HTTP/gRPC 边界从 `[auth]` 配置构造授权器（如基于 `RoleRegistry` 的
    /// `RbacAuthorizer`，P1 实现）并注入。嵌入式无 auth，不调用此方法。
    pub fn with_authorizer(mut self, authorizer: Arc<dyn crate::auth::Authorizer>) -> Self {
        self.authorizer = Some(authorizer);
        self
    }

    /// 注入钩子注册中心（🔴-17.6/18.116：将 HookRegistry 接入 dispatch 路径）
    ///
    /// 不调用此方法 = 不注册钩子（默认，零开销）。
    /// PksDbBuilder 从 [hooks] 配置构造并注入，使 AuthzHook/AccessLogHook 等
    /// 在非分布式模式下也能生效。
    ///
    /// plan40 RLS 读侧迁出：已注入非空列安全策略时，本钩子随 registry
    /// 一起补挂（覆盖"先 with_column_security 后 with_hook_registry"的
    /// 装配序——彼时 registry 尚未到位，钩子只能挂起待补）。
    pub fn with_hook_registry(mut self, registry: Arc<crate::hooks::HookRegistry>) -> Self {
        if !self.column_security.is_permissive()
            && !registry.names().contains(&"column_security")
        {
            registry.register(std::sync::Arc::new(
                crate::column_security_hook::ColumnSecurityHook::new(self.column_security.clone()),
            ));
        }
        self.hook_registry = Some(registry);
        self
    }

    /// 注入共享 MaterializedViewManager（构造器模式，D3 实例级物化视图隔离）
    #[cfg(feature = "mat-view")]
    pub fn with_view_manager(
        mut self,
        view_manager: Arc<crate::storage::materialized_view::MaterializedViewManager>,
    ) -> Self {
        self.view_manager = view_manager;
        self
    }

    /// 注入共享 CamalParamsCache（构造器模式，D3 实例级 CAMAL 隔离）
    pub fn with_camal_cache(
        mut self,
        camal_cache: Arc<crate::storage::camal_tuner::CamalParamsCache>,
    ) -> Self {
        self.camal_cache = camal_cache;
        self
    }

    /// 注入 Saga 日志目录（构造器模式，实例级隔离）
    ///
    /// 测试隔离加固：journal 文件名含 instance_id，多 executor 共享同一
    /// 目录（如测试按 thread id 命名目录）时本实例的 saga 不会读到其他
    /// 实例遗留的 pending 条目。
    pub fn with_saga_journal_dir(mut self, dir: std::path::PathBuf) -> Self {
        let dir = dir.join(format!("inst_{}", self.instance_id));
        let _ = std::fs::create_dir_all(&dir);
        self.saga_journal_dir = Some(dir);
        self
    }

    /// 注入 Saga 日志目录（Option 版本，None 时保持默认）
    pub fn with_saga_journal_dir_opt(mut self, dir: Option<std::path::PathBuf>) -> Self {
        self.saga_journal_dir = dir;
        self
    }

    /// 注入实例持久化目录（引擎层 persist_dir；admin 建表落盘 entity graph 用）
    pub fn with_persist_dir(mut self, dir: Option<std::path::PathBuf>) -> Self {
        self.persist_dir = dir;
        self
    }

    /// 注入共享表锁 map（并发隔离基础设施，跨执行器锁一致）。
    ///
    /// PksDb 持有唯一的 `table_locks`，所有衍生执行器（async/backup/restore）
    /// 必须绑定同一份 Arc，否则并发写在跨执行器时不互斥，PK TOCTOU 与脏读修复
    /// 失效。见 `table_lock.rs`。
    pub fn with_table_locks(
        mut self,
        table_locks: Arc<DashMap<String, Arc<crate::table_lock::TxnTableLock>>>,
    ) -> Self {
        self.table_locks = table_locks;
        self
    }

    /// 注入共享表版本号 map（结果缓存 fencing）。
    pub fn with_table_generations(
        mut self,
        table_generations: Arc<DashMap<String, Arc<AtomicU64>>>,
    ) -> Self {
        self.table_generations = table_generations;
        self
    }

    /// 注入 RegionManager 视图（下一代架构 Breaking Change 入口）。
    ///
    /// None = 不启用 region 裁剪（回退全表扫描）。
    /// Some = 从 bitcask::RegionManager 转换而来的只读快照，
    /// 供 planner_core::plan() 做 ZoneMap/Bloom 裁剪。
    pub fn with_region_manager(
        mut self,
        region_mgr: Option<Arc<crate::storage::region::RegionManager>>,
    ) -> Self {
        self.region_mgr = region_mgr;
        self
    }

    /// 注入集群扩缩容调度器（构造器模式，D6）。
    #[cfg(feature = "distributed")]
    pub fn with_cluster_scaler(
        mut self,
        scaler: Option<Arc<crate::distributed::scaler::ClusterScaler>>,
    ) -> Self {
        self.cluster_scaler = scaler;
        self
    }
}
