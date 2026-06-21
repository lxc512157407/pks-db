//! GPU Fence 同步
//!
//! 成熟度: [Partial] — FenceSyncCore 状态机已实现，GPU Vulkan 集成待启用
//!
//! 设计分层：
//! - `FenceSyncCore`：纯 Rust 状态机，管理 op_id→状态映射 + 完成回调（不依赖 Vulkan）
//! - GPU 集成层在启用 gpu feature 后接入真实 vk::Fence + vkQueueSubmit
//!
//! 状态机：submit(op_id) → Unsigned；signal_complete(op_id) → Signed + 触发回调。
//! wait_all 阻塞直到所有 pending 都变 Signed。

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
/// - wait_all()：阻塞直到所有 Unsigned→Signed（真实 GPU 下对应 vkWaitForFences）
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

    /// 等待所有 pending 操作完成
    ///
    /// 在纯 Rust 模式下，这要求调用方先 signal_complete 所有 pending op。
    /// 真实 GPU 集成下会替换为 vkWaitForFences。
    ///
    /// 返回剩余未完成的 op 数（0 表示全部完成）。
    pub fn wait_all(&self) -> usize {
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

    /// 等待所有 pending 操作完成
    pub fn wait_all(&self) -> Result<usize, String> {
        Ok(self.core.wait_all())
    }
}

// 非 GPU feature 下提供空实现占位
#[cfg(not(feature = "gpu"))]
pub struct FenceSync {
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
    #[allow(dead_code)]
    pub fn wait_all(&mut self) -> Result<(), String> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// submit 后状态应为 Unsigned
    #[test]
    fn test_submit_creates_unsigned_op() {
        let mut fsm = FenceSyncCore::new();
        let op = fsm.submit(None);
        assert_eq!(fsm.op_state(op), Some(FenceState::Unsigned));
        assert_eq!(fsm.pending_count(), 1);
    }

    /// signal_complete 后状态应为 Signed
    #[test]
    fn test_signal_complete_transitions_to_signed() {
        let mut fsm = FenceSyncCore::new();
        let op = fsm.submit(None);
        assert!(fsm.signal_complete(op));
        assert_eq!(fsm.op_state(op), Some(FenceState::Signed));
        assert_eq!(fsm.completed_count(), 1);
    }

    /// 回调在 signal_complete 时触发
    #[test]
    fn test_callback_fires_on_signal() {
        let fired = Arc::new(Mutex::new(false));
        let fired_clone = fired.clone();
        let mut fsm = FenceSyncCore::new();
        let op = fsm.submit(Some(Box::new(move |_| {
            *fired_clone.lock().unwrap() = true;
        })));
        assert!(!*fired.lock().unwrap(), "回调不应在 submit 时触发");
        fsm.signal_complete(op);
        assert!(*fired.lock().unwrap(), "回调应在 signal_complete 时触发");
    }

    /// wait_all 返回剩余 Unsigned 数
    #[test]
    fn test_wait_all_counts_unsigned() {
        let mut fsm = FenceSyncCore::new();
        let op1 = fsm.submit(None);
        let op2 = fsm.submit(None);
        let _op3 = fsm.submit(None);
        assert_eq!(fsm.wait_all(), 3);
        fsm.signal_complete(op1);
        assert_eq!(fsm.wait_all(), 2);
        fsm.signal_complete(op2);
        assert_eq!(fsm.wait_all(), 1);
    }

    /// GC 回收已完成操作
    #[test]
    fn test_gc_removes_completed() {
        let mut fsm = FenceSyncCore::new();
        let op1 = fsm.submit(None);
        let _op2 = fsm.submit(None);
        fsm.signal_complete(op1);
        assert_eq!(fsm.pending_count(), 2);
        let gc_count = fsm.gc_completed();
        assert_eq!(gc_count, 1);
        assert_eq!(fsm.pending_count(), 1);
    }

    /// 重复 signal 同一 op 返回 false
    #[test]
    fn test_double_signal_returns_false() {
        let mut fsm = FenceSyncCore::new();
        let op = fsm.submit(None);
        assert!(fsm.signal_complete(op));
        assert!(!fsm.signal_complete(op), "重复 signal 应返回 false");
    }

    /// signal 不存在的 op 返回 false
    #[test]
    fn test_signal_nonexistent_returns_false() {
        let mut fsm = FenceSyncCore::new();
        assert!(!fsm.signal_complete(999));
    }

    /// op_id 单调递增
    #[test]
    fn test_op_id_monotonic() {
        let mut fsm = FenceSyncCore::new();
        let op1 = fsm.submit(None);
        let op2 = fsm.submit(None);
        let op3 = fsm.submit(None);
        assert!(op2 > op1);
        assert!(op3 > op2);
    }
}
