use super::*;
impl PksDbBuilder {
    /// build 辅助：若用户未显式设置 registry，从数据目录的 pks.toml 加载 PluginConfig +
    /// [cluster]/[storage] 段（G1 集群注入、Phase 3 部署模式、D3/D6/D9 开关捕获）。
    pub(crate) fn load_pks_toml_if_needed(&mut self) {
        if self.registry_explicit {
            return;
        }
        let Some(ref path) = self.path else { return };
        let cfg_path = path.join("pks.toml");
        if !cfg_path.exists() {
            return;
        }
        match crate::config::PksConfig::load(&cfg_path) {
            Ok(config) => {
                self.registry = Arc::new(PluginRegistry::from_config_ext(&config.plugins));
                // 冷层后端配置（[storage] 段，所有 feature 下生效）
                self.storage_config = config.storage.clone();
                // 审计配置（[audit] 段）：retention/GC 从 pks.toml 进 builder 路径
                self.audit_config = config.audit.clone();
                // [security] 段：默认行级安全三档模式（off/owner/strict）。
                // 设置全局进程级模式（owner_stamp::RLS_MODE）——读写过滤/盖章/
                // 闸门全部读它。显式 with_rls_mode 优先（rls_mode_explicit）。
                if !self.rls_mode_explicit
                    && let Some(mode) = crate::auth::RlsMode::parse(&config.security.rls_mode)
                {
                    crate::auth::set_rls_mode(mode);
                }
                #[cfg(feature = "distributed")]
                self.apply_cluster_section(&config.cluster);
            }
            Err(e) => {
                tracing::warn!(
                    config_path = %cfg_path.display(),
                    error = %e,
                    "pks.toml load failed, using default plugin registry"
                );
            }
        }
    }

    /// build 辅助：应用 pks.toml [cluster] 段（仅 distributed feature 下生效）。
    /// 🟠-2（审计批次 03）：节点地址解析失败不再静默跳过——记 error 日志，不注入残缺拓扑。
    #[cfg(feature = "distributed")]
    pub(crate) fn apply_cluster_section(&mut self, cluster: &crate::config::ClusterConfigSection) {
        if self.cluster_config.is_none() {
            match cluster.to_cluster_config() {
                Ok(Some(cluster)) => {
                    tracing::info!(
                        local_id = cluster.local_id.0,
                        node_count = cluster.node_count(),
                        "cluster config loaded from pks.toml [cluster]"
                    );
                    self.cluster_config = Some(cluster);
                }
                Ok(None) => {
                    // 集群未启用或退化为单节点，正常路径
                }
                Err(e) => {
                    tracing::error!(
                        error = %e,
                        "pks.toml [cluster] parse failed, cluster config not injected. \
                         fix node address config and restart"
                    );
                }
            }
        }
        // Phase 3: 捕获部署模式（coupled / disaggregated）
        self.cluster_mode = cluster.mode;
        // D3: 捕获自动分片分裂配置
        self.auto_split_enabled = cluster.auto_split;
        self.auto_split_threshold = cluster.auto_split_threshold;
        // D6: 捕获自动负载均衡配置
        self.auto_scale_enabled = cluster.auto_scale;
        // D9: 捕获 CDC 开关
        self.cdc_enabled = cluster.cdc_enabled;
    }

    /// build 辅助：冷层持久化后端选择（按 [storage].cold_tier + path 自动决定）。
    pub(crate) fn setup_block_persistence(&mut self, is_stateless: bool) -> PksResult<()> {
        if is_stateless || self.block_persistence.is_some() {
            return Ok(());
        }
        use crate::config::ColdTierBackend as Ctb;
        self.block_persistence = match self.storage_config.cold_tier {
            // 用户显式指定对象存储
            Ctb::ObjectStore => {
                #[cfg(feature = "object-store")]
                {
                    Some(Arc::new(
                        crate::storage::tiered_store::backends::ObjectStoreBlockPersistence::from_config(
                            &self.storage_config.object_store,
                        )
                        .map_err(|e| PksError::ConfigError(e))?,
                    ))
                }
                #[cfg(not(feature = "object-store"))]
                {
                    return Err(PksError::ConfigError(
                        pks_common::i18n::msg(
                            "[storage].cold_tier = \"object_store\" requires the object-store feature",
                            &[],
                        ),
                    ));
                }
            }
            // SharedWal / Rpc 由分布式代码路径用 with_block_persistence 显式注入；
            // 若走到这里说明未注入，保持 None（分布式接线由下游 runtime 负责）。
            Ctb::SharedWal | Ctb::Rpc => None,
            // 默认：本地有 path → LocalFile；纯内存无 path → None
            Ctb::LocalFile => {
                if let Some(ref path) = self.path {
                    match crate::storage::tiered_store::backends::LocalFileBlockPersistence::new(
                        path.join("cold"),
                    ) {
                        Ok(p) => Some(p.into_arc()),
                        Err(e) => {
                            tracing::warn!(error = %e, "LocalFileBlockPersistence creation failed, cold tier disabled");
                            None
                        }
                    }
                } else {
                    None
                }
            }
        };
        Ok(())
    }
}
