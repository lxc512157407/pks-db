//! 引擎配置热切换。
//!
//! `PksDb` 读配置远多于写配置，ArcSwap 允许读路径无锁获取稳定快照。

use arc_swap::ArcSwap;
use std::sync::Arc;

use crate::config::PksConfig;

/// 无锁配置快照容器。
#[doc(hidden)]
pub struct ConfigHolder {
    config: ArcSwap<PksConfig>,
}

impl ConfigHolder {
    /// 创建配置容器。
    #[doc(hidden)]
    pub fn new(config: PksConfig) -> Self {
        Self {
            config: ArcSwap::from_pointee(config),
        }
    }

    /// 获取当前配置快照。
    #[doc(hidden)]
    pub fn load(&self) -> Arc<PksConfig> {
        self.config.load_full()
    }

    /// 原子替换配置快照。
    #[doc(hidden)]
    pub fn store(&self, config: PksConfig) {
        self.config.store(Arc::new(config));
    }
}

impl Default for ConfigHolder {
    fn default() -> Self {
        Self::new(PksConfig::default())
    }
}
