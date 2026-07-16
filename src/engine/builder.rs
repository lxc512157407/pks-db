//! PKS-DB 启动期 Builder。
//!
//! Builder 统一校验启动所需组件，避免 open_* 分支各自散落初始化逻辑。

use crate::engine::PksDb;
use crate::error::{PksError, PksResult};
use crate::plugin::PluginRegistry;
use crate::storage::pks_backend::StorageBackend;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// PKS-DB 启动期构建器。
pub struct PksDbBuilder {
    path: Option<PathBuf>,
    engine: String,
    registry: Arc<PluginRegistry>,
    /// 用户是否已显式设置 registry（via with_registry / with_plugin_config）。
    /// false → build() 会尝试从数据目录的 pks.toml 加载 PluginConfig 自动注册。
    registry_explicit: bool,
}

impl PksDbBuilder {
    /// 创建内存数据库 Builder。
    pub fn memory() -> Self {
        Self {
            path: None,
            engine: "bitcask".to_string(),
            registry: Arc::new(PluginRegistry::with_defaults()),
            registry_explicit: false,
        }
    }

    /// 创建持久化数据库 Builder。
    pub fn persistent(path: impl AsRef<Path>) -> Self {
        Self {
            path: Some(path.as_ref().to_path_buf()),
            engine: "bitcask".to_string(),
            registry: Arc::new(PluginRegistry::with_defaults()),
            registry_explicit: false,
        }
    }

    /// 选择存储引擎。
    pub fn with_engine(mut self, engine: impl Into<String>) -> Self {
        self.engine = engine.into();
        self
    }

    /// 使用已有注册中心。
    pub fn with_registry(mut self, registry: Arc<PluginRegistry>) -> Self {
        self.registry = registry;
        self.registry_explicit = true;
        self
    }

    /// 按 PluginConfig 开关构建注册中心（Plan 6 P6.R20：配置驱动注册）。
    ///
    /// 默认 memory()/persistent() 用 `with_defaults()` 无条件全注册，配置开关失效；
    /// 调用此方法后，仅注册 config 中 enabled=true 的插件，使 `PluginConfig`
    /// 在所有 open_* 入口（不限于 open_with_config）都生效。
    pub fn with_plugin_config(mut self, config: &crate::config::PluginConfig) -> Self {
        self.registry = Arc::new(PluginRegistry::from_config(config));
        self.registry_explicit = true;
        self
    }

    /// 构建 PksDb。
    pub fn build(mut self) -> PksResult<PksDb> {
        // A-82-6: 若用户未显式设置 registry，尝试从数据目录的 pks.toml 加载 PluginConfig。
        if !self.registry_explicit {
            if let Some(ref path) = self.path {
                let cfg_path = path.join("pks.toml");
                if cfg_path.exists() {
                    match crate::config::PksConfig::load(&cfg_path) {
                        Ok(config) => {
                            self.registry = Arc::new(PluginRegistry::from_config(&config.plugins));
                        }
                        Err(e) => {
                            tracing::warn!(
                                config_path = %cfg_path.display(),
                                error = %e,
                                "加载 pks.toml 配置失败，使用默认插件注册"
                            );
                        }
                    }
                }
            }
        }
        let storage = self.create_storage()?;
        PksDb::from_components(storage, self.registry, self.path)
    }

    fn create_storage(&self) -> PksResult<Arc<dyn StorageBackend>> {
        match &self.path {
            Some(path) => self
                .registry
                .create_persistent_backend_by(&self.engine, path),
            None => self.registry.create_memory_backend_by(&self.engine),
        }
        .map_err(|e| PksError::PluginError(e.to_string()))
    }
}
