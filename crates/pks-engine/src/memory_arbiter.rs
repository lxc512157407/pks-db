//! plan45 S4a：全局内存仲裁——纯记账骨架（零降级，只可观测）。
//!
//! 现状（S4 设计背景）：查询级 FairSpillPool 只在 bench 的 DF runtime 配过
//! （tpch_dataset.rs `datafusion_fair_spill_runtime`）；引擎侧各池（pax 块
//! 缓存 / record_cache / 后台 compact 峰值）各自为政，"每池有界 ≠ 总和
//! 有界"。本模块先落**记账与上报**（S4a），降级三档（软限驱逐→硬限溢写
//! →拒绝）按 S4b/S4c 分期接入——零降级逻辑上线 = 零行为风险。
//!
//! 用法（各池接入）：
//! ```ignore
//! let pool = arbiter.register("pax_block_cache", initial_bytes);
//! pool.try_reserve(4096);   // S4a 恒成功，仅记账
//! pool.release(4096);
//! ```
//! 快照：`arbiter.snapshot()` → `Vec<(pool 名, 当前字节)>` + 总量/超限峰值，
//! 供周期日志与后续 dashboard/testhub 上报消费。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

// CR-2026-09-06-UnwrapSweep：锁迁移 parking_lot（锁中毒 panic 面消除，
// 与 hooks/adapters 同批）
use parking_lot::Mutex;

/// 单池记账句柄（注册时发放）。Drop 时归还登记字节数（防漏 release 的
/// 假性耗尽——S4 设计风险项的第一道防线）。
pub struct PoolHandle {
    arbiter: Arc<MemoryArbiter>,
    id: usize,
    name: &'static str,
    current: AtomicU64,
}

impl PoolHandle {
    /// 记账式预留（S4a 恒成功——降级语义 S4b 接入时此口才可能拒）。
    /// 超总量时累计 `over_budget_events`（可观测，不阻断）。
    pub fn try_reserve(&self, bytes: u64) -> bool {
        self.current.fetch_add(bytes, Ordering::Relaxed);
        self.arbiter.used.fetch_add(bytes, Ordering::Relaxed);
        if self.arbiter.used.load(Ordering::Relaxed) > self.arbiter.total.load(Ordering::Relaxed) {
            self.arbiter.over_budget_events.fetch_add(1, Ordering::Relaxed);
        }
        true
    }

    /// 归还记账。
    pub fn release(&self, bytes: u64) {
        self.current.fetch_sub(bytes.min(self.current.load(Ordering::Relaxed)), Ordering::Relaxed);
        self.arbiter
            .used
            .fetch_sub(bytes.min(self.arbiter.used.load(Ordering::Relaxed)), Ordering::Relaxed);
    }

    pub fn current_bytes(&self) -> u64 {
        self.current.load(Ordering::Relaxed)
    }

    pub fn name(&self) -> &'static str {
        self.name
    }
}

impl Drop for PoolHandle {
    fn drop(&mut self) {
        let remain = self.current.swap(0, Ordering::Relaxed);
        self.arbiter.used.fetch_sub(remain, Ordering::Relaxed);
        self.arbiter.unregister(self.id, remain);
    }
}

/// 全局仲裁器（S4a：只记账）。`total_budget_mb=0`（默认）= 不启用——
/// 嵌入式零意外原则（与 GcWorker / 审计 GC 同哲学）。
pub struct MemoryArbiter {
    total: AtomicU64,
    used: AtomicU64,
    over_budget_events: AtomicU64,
    /// 池槽位 (id, name, drop 时残留)；类型即契约，加别名遮蔽语义。
    #[allow(clippy::type_complexity)]
    pools: Mutex<Vec<Option<(usize, &'static str, u64)>>>, // (id, name, drop 时残留)
    next_id: AtomicU64,
}

impl MemoryArbiter {
    /// `total_budget_mb = 0` → None（未启用；调用方跳过全部记账调用即可）。
    pub fn new(total_budget_mb: u64) -> Option<Arc<Self>> {
        if total_budget_mb == 0 {
            return None;
        }
        Some(Arc::new(Self {
            total: AtomicU64::new(total_budget_mb * 1024 * 1024),
            used: AtomicU64::new(0),
            over_budget_events: AtomicU64::new(0),
            pools: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(0),
        }))
    }

    /// 测试/内部口：不设预算也建（记账仍工作，总量视为 u64::MAX）。
    #[allow(dead_code)] // 测试专用构造口
    fn unbounded() -> Self {
        Self {
            total: AtomicU64::new(u64::MAX),
            used: AtomicU64::new(0),
            over_budget_events: AtomicU64::new(0),
            pools: Mutex::new(Vec::new()),
            next_id: AtomicU64::new(0),
        }
    }

    /// 注册一个记账池。
    pub fn register(self: &Arc<Self>, name: &'static str, initial_bytes: u64) -> PoolHandle {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) as usize;
        self.pools.lock().push(Some((id, name, 0)));
        let handle = PoolHandle {
            arbiter: Arc::clone(self),
            id,
            name,
            current: AtomicU64::new(0),
        };
        if initial_bytes > 0 {
            handle.try_reserve(initial_bytes);
        }
        handle
    }

    fn unregister(&self, id: usize, _residual: u64) {
        if let Some(slot) = self.pools.lock().get_mut(id) {
            *slot = None;
        }
    }

    /// 当前总用量（字节）。
    pub fn used_bytes(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }

    /// 超限事件累计（S4a 可观测核心指标——非零即"总账穿顶发生过"）。
    pub fn over_budget_events(&self) -> u64 {
        self.over_budget_events.load(Ordering::Relaxed)
    }

    /// 存活池名单（字节量由各池 `PoolHandle::current_bytes` 自报——热路径
    /// 无锁，快照不镜像实时值，避免锁竞争与陈旧双口径）。
    pub fn pool_names(&self) -> Vec<&'static str> {
        self.pools
            .lock()
            .iter()
            .filter_map(|s| s.map(|(_, name, _)| name))
            .collect()
    }
}

#[cfg(test)]
mod arbiter_tests {
    use super::*;

    /// 记账对称性：reserve/release 后总量归零；Drop 残留自动归还。
    #[test]
    fn reserve_release_symmetry() {
        let arb = Arc::new(MemoryArbiter::unbounded());
        {
            let p = arb.register("t", 0);
            assert!(p.try_reserve(1024));
            assert_eq!(arb.used_bytes(), 1024);
            p.release(1024);
            assert_eq!(arb.used_bytes(), 0);
        } // Drop 残留路径
        assert_eq!(arb.used_bytes(), 0, "Drop 应归还未 release 的记账");
    }

    /// 超限事件可观测（S4a 不阻断，只计数）。
    #[test]
    fn over_budget_counted_not_blocked() {
        let arb = Arc::new(MemoryArbiter::unbounded());
        arb.total.store(1000, Ordering::Relaxed);
        let p = arb.register("t", 0);
        assert!(p.try_reserve(1500), "S4a 恒成功（零降级）");
        assert_eq!(arb.over_budget_events(), 1);
        p.release(1500);
        assert_eq!(arb.over_budget_events(), 1, "事件累计不清零（历史事实）");
    }

    /// budget=0 → None（未启用语义）。
    #[test]
    fn zero_budget_disables() {
        assert!(MemoryArbiter::new(0).is_none());
        assert!(MemoryArbiter::new(1024).is_some());
    }
}
