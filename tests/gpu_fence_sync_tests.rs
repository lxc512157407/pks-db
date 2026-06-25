//! GPU Fence 同步状态机集成测试
//!
//! 迁移自 `src/storage/gpu/fence_sync.rs` 内嵌测试（铁律 16：测试代码与正式代码分离）。
//! 覆盖 FenceSyncCore 状态转换、回调触发、GC 回收、单调 op_id 行为。

use pks_db::storage::gpu::fence_sync::{CompletionCallback, FenceState, FenceSyncCore, OpId};
use std::sync::{Arc, Mutex};

/// submit 后状态应为 Unsigned（且 pending_count=1）
#[test]
fn fence_sync_submit_creates_unsigned_op() {
    let mut fsm = FenceSyncCore::new();
    let op: OpId = fsm.submit(None);
    assert_eq!(fsm.op_state(op), Some(FenceState::Unsigned));
    assert_eq!(fsm.pending_count(), 1);
}

/// signal_complete 后状态应为 Signed（completed_count++）
#[test]
fn fence_sync_signal_transitions_to_signed() {
    let mut fsm = FenceSyncCore::new();
    let op = fsm.submit(None);
    assert!(fsm.signal_complete(op));
    assert_eq!(fsm.op_state(op), Some(FenceState::Signed));
    assert_eq!(fsm.completed_count(), 1);
}

/// 回调在 signal_complete 时触发（不在 submit 时触发）
#[test]
fn fence_sync_callback_fires_on_signal() {
    let fired = Arc::new(Mutex::new(false));
    let fired_clone = fired.clone();
    let callback: CompletionCallback = Box::new(move |_| {
        *fired_clone.lock().unwrap() = true;
    });
    let mut fsm = FenceSyncCore::new();
    let op = fsm.submit(Some(callback));
    assert!(!*fired.lock().unwrap(), "回调不应在 submit 时触发");
    fsm.signal_complete(op);
    assert!(*fired.lock().unwrap(), "回调应在 signal_complete 时触发");
}

/// unsigned_count 返回剩余 Unsigned 数（随 signal 递减）
#[test]
fn fence_sync_unsigned_count_counts_unsigned() {
    let mut fsm = FenceSyncCore::new();
    let op1 = fsm.submit(None);
    let op2 = fsm.submit(None);
    let _op3 = fsm.submit(None);
    assert_eq!(fsm.unsigned_count(), 3);
    fsm.signal_complete(op1);
    assert_eq!(fsm.unsigned_count(), 2);
    fsm.signal_complete(op2);
    assert_eq!(fsm.unsigned_count(), 1);
}

/// GC 回收已完成操作（释放内存）
#[test]
fn fence_sync_gc_removes_completed() {
    let mut fsm = FenceSyncCore::new();
    let op1 = fsm.submit(None);
    let _op2 = fsm.submit(None);
    fsm.signal_complete(op1);
    assert_eq!(fsm.pending_count(), 2);
    let gc_count = fsm.gc_completed();
    assert_eq!(gc_count, 1);
    assert_eq!(fsm.pending_count(), 1);
}

/// 重复 signal 同一 op 返回 false（幂等保护）
#[test]
fn fence_sync_double_signal_returns_false() {
    let mut fsm = FenceSyncCore::new();
    let op = fsm.submit(None);
    assert!(fsm.signal_complete(op));
    assert!(!fsm.signal_complete(op), "重复 signal 应返回 false");
}

/// signal 不存在的 op 返回 false（防误用）
#[test]
fn fence_sync_signal_nonexistent_returns_false() {
    let mut fsm = FenceSyncCore::new();
    assert!(!fsm.signal_complete(999));
}

/// op_id 单调递增（不会重复分配）
#[test]
fn fence_sync_op_id_is_monotonic() {
    let mut fsm = FenceSyncCore::new();
    let op1 = fsm.submit(None);
    let op2 = fsm.submit(None);
    let op3 = fsm.submit(None);
    assert!(op2 > op1);
    assert!(op3 > op2);
}
