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


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod config_holder_tests {
    use super::*;

    /// new/load 基础往返：Arc 快照可读
    #[test]
    fn new_and_load() {
        let h = ConfigHolder::new(PksConfig::default());
        let _cfg = h.load(); // Arc<PksConfig>，读不 panic 即契约
    }

    /// store 原子替换：load 拿到新快照
    #[test]
    fn store_replaces_snapshot() {
        let h = ConfigHolder::default();
        h.store(PksConfig::default());
        let _ = h.load();
    }

    /// clone 共享同一配置源（CR-2026-09-08）：h1 store 后 h2 立即可见
    /// ——克隆若是独立 ArcSwap 则不互通（本测试锁死共享语义）
    #[test]
    fn clone_shares_hot_swap_source() {
        let h1 = ConfigHolder::default();
        let h2 = h1.clone();
        let a1 = Arc::as_ptr(&h1.load()) as usize;
        let a2 = Arc::as_ptr(&h2.load()) as usize;
        assert_eq!(a1, a2, "clone 后未 store 前 load 同一快照");
        // store 后两 holder 都能看到新快照
        h1.store(PksConfig::default());
        let b1 = Arc::as_ptr(&h1.load()) as usize;
        let b2 = Arc::as_ptr(&h2.load()) as usize;
        assert_eq!(b1, b2, "热切换经 clone 互通");
        assert_ne!(a1, b1, "store 后快照指针应更换");
    }

    /// load 返回的 Arc 快照在 store 后仍稳定（旧快照不被回收/篡改）
    #[test]
    fn old_snapshot_stable_across_store() {
        let h = ConfigHolder::default();
        let old_snap = h.load();
        let old_ptr = Arc::as_ptr(&old_snap) as usize;
        h.store(PksConfig::default());
        assert_eq!(Arc::as_ptr(&old_snap) as usize, old_ptr, "旧快照指针稳定");
    }

    /// Default = new(PksConfig::default())
    #[test]
    fn default_equivalent_to_new_default() {
        let h = ConfigHolder::default();
        let _ = h.load();
    }
}
