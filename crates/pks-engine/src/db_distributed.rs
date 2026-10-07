use super::*;
impl PksDb {
    /// SQL 事务注册表槽访问器（datafusion 域 registry_for 惰性填充 + downcast）。
    #[cfg(feature = "datafusion-integration")]
    pub fn sql_txn_registry_slot(
        &self,
    ) -> &std::sync::OnceLock<Arc<dyn std::any::Any + Send + Sync>> {
        &self.sql_txn_registry_slot
    }

    /// SQL schema 命名空间注册表槽访问器（同款类型擦除，惰性填充 + downcast）。
    #[cfg(feature = "datafusion-integration")]
    pub fn sql_schema_registry_slot(
        &self,
    ) -> &std::sync::OnceLock<Arc<dyn std::any::Any + Send + Sync>> {
        &self.sql_schema_registry_slot
    }

    /// SQL 用户定义类型（DOMAIN / TYPE）注册表槽访问器。
    #[cfg(feature = "datafusion-integration")]
    pub fn sql_type_registry_slot(
        &self,
    ) -> &std::sync::OnceLock<Arc<dyn std::any::Any + Send + Sync>> {
        &self.sql_type_registry_slot
    }

    /// 获取分布式运行时（仅启用 distributed feature 且通过 with_cluster_config 构建时可用）
    #[cfg(feature = "distributed")]
    pub fn distributed(&self) -> Option<&Arc<crate::distributed::runtime::DistributedRuntime>> {
        self.distributed.as_ref()
    }

    /// 获取无状态计算节点（仅 with_stateless_compute 构建时可用）
    ///
    /// build 后需手动调 `.start()` 才会增量重放 SharedWal 预热缓存（若有 local_cache）。
    #[cfg(feature = "distributed")]
    pub fn compute_node(
        &self,
    ) -> Option<&Arc<crate::distributed::stateless_compute::StatelessComputeNode>> {
        self.compute_node.as_ref()
    }

    /// 统一钩子注册中心（入口层共享）。HTTP/mcp 层经此触发 `on_access`（访问记录②）；
    /// 分布式层触发 ③闸门/④WAL/节点。None = 未启用（走旧路径）。
    pub fn hook_registry(&self) -> Option<&Arc<crate::hooks::HookRegistry>> {
        self.hook_registry.as_ref()
    }

    /// 手动触发分片分裂（shard_count 翻倍）。
    ///
    /// ⚠️ 单节点视角触发，假设本节点有全集群 rpc 访问。生产级需集群协调。
    /// 需分布式模式 + 注入 rpc_client（builder.with_rpc_client）。
    #[cfg(feature = "distributed")]
    pub fn split_shards(&self, tables: &[String]) -> crate::error::PksResult<()> {
        let rt = self
            .distributed
            .as_ref()
            .ok_or_else(|| crate::error::PksError::Internal("split_shards requires distributed mode".into()))?;
        rt.split_shards(tables)?;
        Ok(())
    }

    /// 手动触发重平衡到指定 shard 数。
    #[cfg(feature = "distributed")]
    pub fn rebalance_shards(
        &self,
        target_count: u32,
        tables: &[String],
    ) -> crate::error::PksResult<()> {
        let rt = self.distributed.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal("rebalance_shards requires distributed mode".into())
        })?;
        rt.rebalance_shards(target_count, tables)?;
        Ok(())
    }

    /// 手动触发分片合并（shard_count 减半）。需 shard_count >= 2。
    #[cfg(feature = "distributed")]
    pub fn merge_shards(&self, tables: &[String]) -> crate::error::PksResult<()> {
        let rt = self
            .distributed
            .as_ref()
            .ok_or_else(|| crate::error::PksError::Internal("merge_shards requires distributed mode".into()))?;
        rt.merge_shards(tables)?;
        Ok(())
    }

    /// 是否已启用分布式模式
    #[cfg(feature = "distributed")]
    pub fn is_distributed(&self) -> bool {
        self.distributed.is_some()
    }

    /// 获取共享 WAL（Phase 3 存算分离模式）
    #[cfg(feature = "distributed")]
    pub fn shared_wal(&self) -> Option<&Arc<dyn crate::distributed::shared_wal::SharedWal>> {
        self.shared_wal.as_ref()
    }

    /// 获取 CXL 内存池（Phase 4 内存池化模式）
    #[cfg(all(feature = "distributed", feature = "experimental-cxl"))]
    pub fn cxl_pool(&self) -> Option<&Arc<crate::distributed::cxl_memory::CxlMemoryPool>> {
        self.cxl_pool.as_ref()
    }

    /// 获取 CDC 管理器（用于变更数据捕获）
    #[cfg(feature = "distributed")]
    pub fn cdc_manager(&self) -> Option<&Arc<crate::distributed::cdc::DistributedCdcManager>> {
        self.cdc_manager.as_ref()
    }

    /// 创建 CDC 流（拉取变更事件）
    ///
    /// 返回 `LocalCdcStream`，调用方通过 `pull(since_lsn)` 获取变更集。
    #[cfg(feature = "distributed")]
    pub fn cdc_stream(
        &self,
        consumer_id: impl Into<String>,
    ) -> Option<Arc<dyn crate::distributed::cdc::CdcStream + Send + Sync>> {
        // SAFETY: CDC 流返回全量行变更（无 owner 过滤）。当前仅进程内 API，
        // 无 HTTP/gRPC 外部端点，但任何调用方均可读取全库数据。未来暴露
        // 网络端点时必须加 owner 过滤或限制为 super-admin。
        // （plan24 P0a-1 安全网，20260825 审计发现拆分中丢失，补回。）
        tracing::warn!(target = "security", "CDC stream accessed — no owner filter applies");
        self.cdc_manager
            .as_ref()
            .map(|mgr| mgr.create_stream(consumer_id))
    }

    /// D9：接线 CDC 跨节点事件流——为 CDC 管理器注册集群所有 peer 节点的远程观察者。
    ///
    /// 在分布式模式且 CDC 管理器 + 分布式运行时都已初始化时调用：
    /// 从集群配置取出 peer id，调 `register_peer_observers`。
    /// 之后 Leader 侧可调 `cdc_manager.fan_out_changeset` 把变更推送到 peer。
    #[cfg(feature = "distributed")]
    pub fn wire_cdc_peer_observers(&self) -> PksResult<()> {
        let cdc = self.cdc_manager.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal(pks_common::i18n::msg(
                "wire_cdc_peer_observers requires an initialized cdc_manager",
                &[],
            ))
        })?;
        let runtime = self.distributed.as_ref().ok_or_else(|| {
            crate::error::PksError::Internal(pks_common::i18n::msg(
                "wire_cdc_peer_observers requires an initialized distributed runtime",
                &[],
            ))
        })?;
        runtime.wire_cdc_peer_observers(cdc);
        Ok(())
    }
}
