//! GPU Fence 同步
//!
//! 成熟度: [Partial] — FenceSyncCore 状态机已实现，GPU Vulkan 集成待启用
//!
//! 设计分层：
//! - `FenceSyncCore`：纯 Rust 状态机，管理 op_id→状态映射 + 完成回调（不依赖 Vulkan）
//! - GPU 集成层在启用 gpu feature 后接入真实 vk::Fence + vkQueueSubmit
//!
//! 状态机：submit(op_id) → Unsigned；signal_complete(op_id) → Signed + 触发回调。
//! unsigned_count 返回未完成的 pending 数量（非阻塞）。

use std::collections::HashMap;

/// Fence 同步状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FenceState {
    /// Fence 未触发（对应 GPU 操作未完成）
    Unsigned,
    /// Fence 已触发（对应 GPU 操作完成）
    Signed,
}

/// 操作 ID（submit 时分配，用于后续 signal/wait）
pub type OpId = u64;

/// 完成回调类型（纯 Rust，不依赖 Vulkan handle）
pub type CompletionCallback = Box<dyn FnOnce(Result<(), String>) + Send + 'static>;

/// Fence 同步状态机核心（纯 Rust，不依赖 Vulkan）
///
/// 管理 pending 操作的状态转换 + 回调通知：
/// - submit()：注册新操作，返回 op_id，状态=Unsigned
/// - signal_complete()：标记操作完成，状态=Signed，触发回调
/// - unsigned_count()：返回 Unsigned 状态数量（真实 GPU 下可扩展为 vkWaitForFences 阻塞等待）
///
/// 回调在 signal_complete 时同步触发（模拟 GPU 完成通知）。
pub struct FenceSyncCore {
    /// pending 操作：op_id → (FenceState, 可选回调)
    pending: HashMap<OpId, (FenceState, Option<CompletionCallback>)>,
    /// 下一个 op_id
    next_op_id: OpId,
    /// 已完成 op 数（统计）
    completed_count: u64,
}

impl FenceSyncCore {
    /// 创建状态机
    pub fn new() -> Self {
        Self {
            pending: HashMap::new(),
            next_op_id: 0,
            completed_count: 0,
        }
    }

    /// 提交一个新操作，返回 op_id
    ///
    /// 操作初始状态为 Unsigned。可选传入完成回调，在 signal_complete 时触发。
    pub fn submit(&mut self, callback: Option<CompletionCallback>) -> OpId {
        let id = self.next_op_id;
        self.next_op_id += 1;
        self.pending.insert(id, (FenceState::Unsigned, callback));
        id
    }

    /// 标记操作完成，触发回调
    ///
    /// 返回 true 如果操作存在且状态从 Unsigned→Signed；
    /// 返回 false 如果操作不存在或已完成。
    pub fn signal_complete(&mut self, op_id: OpId) -> bool {
        if let Some(entry) = self.pending.get_mut(&op_id) {
            if entry.0 == FenceState::Signed {
                return false; // 已完成
            }
            entry.0 = FenceState::Signed;
            // 取出回调并在状态机外触发（避免持有借用）
            let cb = entry.1.take();
            self.completed_count += 1;
            if let Some(callback) = cb {
                callback(Ok(()));
            }
            true
        } else {
            false
        }
    }

    /// B47: 统计未完成的 pending 操作数（非阻塞）
    ///
    /// 原名 `wait_all` 语义误导——此方法不阻塞等待，仅返回 Unsigned 状态的数量。
    /// 若需阻塞等待，调用方应轮询此方法或使用 Condvar。
    pub fn unsigned_count(&self) -> usize {
        self.pending
            .values()
            .filter(|(s, _)| *s == FenceState::Unsigned)
            .count()
    }

    /// 获取操作状态
    pub fn op_state(&self, op_id: OpId) -> Option<FenceState> {
        self.pending.get(&op_id).map(|(s, _)| *s)
    }

    /// GC 已完成的操作（释放内存）
    ///
    /// 返回回收的操作数。
    pub fn gc_completed(&mut self) -> usize {
        let before = self.pending.len();
        self.pending.retain(|_, (s, _)| *s == FenceState::Unsigned);
        before - self.pending.len()
    }

    /// pending 操作总数
    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    /// 已完成操作数
    pub fn completed_count(&self) -> u64 {
        self.completed_count
    }
}

impl Default for FenceSyncCore {
    fn default() -> Self {
        Self::new()
    }
}

// ============================================================================
// GPU 集成层（Vulkan feature 启用时可用）
// ============================================================================

/// GPU 计算完成回调类型（Vulkan 版）
#[cfg(feature = "gpu")]
pub type VulkanCompletionCallback = Box<dyn FnOnce(Result<(), String>) + Send + 'static>;

/// Fence 同步管理器（GPU 集成层）
///
/// 成熟度：[Partial] — 算法层（FenceSyncCore）已实现，Vulkan vk::Fence 集成待接入
#[cfg(feature = "gpu")]
pub struct FenceSync {
    /// 算法核心
    core: FenceSyncCore,
}

#[cfg(feature = "gpu")]
impl FenceSync {
    /// 创建 fence 同步管理器
    pub fn new() -> Self {
        Self {
            core: FenceSyncCore::new(),
        }
    }

    /// 提交 GPU 操作并关联 fence
    pub fn submit_with_callback(
        &mut self,
        callback: Option<VulkanCompletionCallback>,
    ) -> Result<OpId, String> {
        Ok(self.core.submit(callback))
    }

    /// 标记操作完成
    pub fn signal_complete(&mut self, op_id: OpId) -> bool {
        self.core.signal_complete(op_id)
    }

    /// B47: 统计未完成的 pending 操作数（非阻塞，返回 Unsigned 数量）
    pub fn unsigned_count(&self) -> Result<usize, String> {
        Ok(self.core.unsigned_count())
    }
}

// 非 GPU feature 下提供空实现占位
#[cfg(not(feature = "gpu"))]
pub struct FenceSync {
    #[allow(dead_code)] // 占位核心（non-gpu 路径无状态机语义）
    core: FenceSyncCore,
}

#[cfg(not(feature = "gpu"))]
impl FenceSync {
    #[allow(dead_code)]
    pub fn new() -> Self {
        Self {
            core: FenceSyncCore::new(),
        }
    }
    /// B47: 统计未完成的 pending 操作数（non-gpu 空实现）
    #[allow(dead_code)]
    pub fn unsigned_count(&mut self) -> Result<(), String> {
        Ok(())
    }
}

impl Default for FenceSync {
    fn default() -> Self {
        #[cfg(feature = "gpu")]
        {
            FenceSync::new()
        }
        #[cfg(not(feature = "gpu"))]
        {
            FenceSync::new()
        }
    }
}

// ────────────────── FenceSyncCore 状态机覆盖（纯 Rust，无 Vulkan）──────────────────

#[cfg(test)]
mod fence_sync_core_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// 初始态：零 pending、零完成、首 op_id = 0
    #[test]
    fn new_starts_empty() {
        let core = FenceSyncCore::new();
        assert_eq!(core.pending_count(), 0);
        assert_eq!(core.completed_count(), 0);
        assert_eq!(core.unsigned_count(), 0);
        assert!(core.op_state(0).is_none());
    }

    /// submit 分配递增 op_id，初始状态 Unsigned
    #[test]
    fn submit_assigns_monotonic_ids() {
        let mut core = FenceSyncCore::new();
        let a = core.submit(None);
        let b = core.submit(None);
        assert_eq!(a, 0);
        assert_eq!(b, 1);
        assert_eq!(core.op_state(a), Some(FenceState::Unsigned));
        assert_eq!(core.op_state(b), Some(FenceState::Unsigned));
        assert_eq!(core.pending_count(), 2);
    }

    /// signal_complete：Unsigned→Signed，返回 true，完成计数 +1
    #[test]
    fn signal_completes_unsigned() {
        let mut core = FenceSyncCore::new();
        let id = core.submit(None);
        assert!(core.signal_complete(id));
        assert_eq!(core.op_state(id), Some(FenceState::Signed));
        assert_eq!(core.completed_count(), 1);
        assert_eq!(core.unsigned_count(), 0);
    }

    /// 重复 signal 已 Signed 的 op → false 且不重复计数
    #[test]
    fn signal_twice_returns_false() {
        let mut core = FenceSyncCore::new();
        let id = core.submit(None);
        assert!(core.signal_complete(id));
        assert!(!core.signal_complete(id), "二次 signal 应 false");
        assert_eq!(core.completed_count(), 1, "不重复计数");
    }

    /// signal 未知 op_id → false
    #[test]
    fn signal_unknown_id_false() {
        let mut core = FenceSyncCore::new();
        assert!(!core.signal_complete(999));
    }

    /// unsigned_count 混合状态只数 Unsigned
    #[test]
    fn unsigned_count_mixed_states() {
        let mut core = FenceSyncCore::new();
        let a = core.submit(None);
        let _b = core.submit(None);
        let c = core.submit(None);
        core.signal_complete(a);
        core.signal_complete(c);
        assert_eq!(core.unsigned_count(), 1, "仅中间一个未完成");
        assert_eq!(core.pending_count(), 3);
        assert_eq!(core.completed_count(), 2);
    }

    /// op_state 未知 → None
    #[test]
    fn op_state_unknown_none() {
        let core = FenceSyncCore::new();
        assert_eq!(core.op_state(42), None);
    }

    /// gc_completed：回收全部 Signed、保留 Unsigned，返回回收数
    #[test]
    fn gc_completed_reclaims_signed_only() {
        let mut core = FenceSyncCore::new();
        let a = core.submit(None);
        let b = core.submit(None);
        let _c = core.submit(None);
        core.signal_complete(a);
        core.signal_complete(b);

        let reclaimed = core.gc_completed();
        assert_eq!(reclaimed, 2, "回收两个已完成");
        assert_eq!(core.pending_count(), 1);
        assert_eq!(core.unsigned_count(), 1);
        assert_eq!(core.op_state(a), None, "已回收的 op 查无状态");
        // 空 GC 再跑 → 0
        assert_eq!(core.gc_completed(), 0);
    }

    /// 完成回调在 signal 时同步触发（带 Ok）
    #[test]
    fn completion_callback_fires_on_signal() {
        let fired = Arc::new(AtomicUsize::new(0));
        let f2 = fired.clone();
        let mut core = FenceSyncCore::new();
        let id = core.submit(Some(Box::new(move |_r| {
            f2.fetch_add(1, Ordering::SeqCst);
        })));
        assert_eq!(fired.load(Ordering::SeqCst), 0, "submit 不触发");
        core.signal_complete(id);
        assert_eq!(fired.load(Ordering::SeqCst), 1, "signal 触发回调");
        // 回调只触发一次（take 语义）
        core.signal_complete(id);
        assert_eq!(fired.load(Ordering::SeqCst), 1);
    }

    /// 无回调 op 与有回调 op 混用互不影响
    #[test]
    fn mixed_callback_and_none_ops() {
        let fired = Arc::new(AtomicUsize::new(0));
        let f2 = fired.clone();
        let mut core = FenceSyncCore::new();
        let with_cb = core.submit(Some(Box::new(move |_r| {
            f2.fetch_add(1, Ordering::SeqCst);
        })));
        let no_cb = core.submit(None);
        core.signal_complete(no_cb);
        assert_eq!(fired.load(Ordering::SeqCst), 0);
        core.signal_complete(with_cb);
        assert_eq!(fired.load(Ordering::SeqCst), 1);
        assert_eq!(core.completed_count(), 2);
    }

    /// Default 与 new 等价
    #[test]
    fn default_equals_new() {
        let d = FenceSyncCore::default();
        assert_eq!(d.pending_count(), 0);
        assert_eq!(d.completed_count(), 0);
    }
}
