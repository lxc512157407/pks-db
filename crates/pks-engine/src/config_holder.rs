//! 引擎配置热切换。
//!
//! `PksDb` 读配置远多于写配置，ArcSwap 允许读路径无锁获取稳定快照。

use arc_swap::ArcSwap;
use std::sync::Arc;

use crate::config::PksConfig;

/// 无锁配置快照容器。
#[doc(hidden)]
pub struct ConfigHolder {
    config: Arc<ArcSwap<PksConfig>>,
}

impl Clone for ConfigHolder {
    /// 共享同一配置源（CR-2026-09-08 控制面 E2E）。
    ///
    /// ArcSwapAny 不实现 Clone（Guard 语义与克隆冲突）——不能
    /// `from(load_full())` 那会创建**独立的** ArcSwap，克隆后热切换不再互通。
    /// 正确语义：字段包 `Arc<ArcSwap>`（构造点同改），克隆 = 共享 Arc，
    /// 两 holder 永远看到同一热切换配置源。
    fn clone(&self) -> Self {
        Self {
            config: Arc::clone(&self.config),
        }
    }
}

impl ConfigHolder {
    /// 创建配置容器。
    #[doc(hidden)]
    pub fn new(config: PksConfig) -> Self {
        Self {
            config: Arc::new(ArcSwap::from_pointee(config)),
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
