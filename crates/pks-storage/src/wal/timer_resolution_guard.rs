//! Windows 定时器粒度提升（timer_resolution_guard）——WAL 攒批等待的正确性前置。
//!
//! 背景（olap-track-validation-20261003 §5 归因）：`GroupCommitWal` 的攒批
//! 循环用 `recv_timeout(1ms)` 级等待，Windows 内核等待对象被默认定时器
//! 粒度（15.6ms）取整——实测 `recv_timeout(1ms)` 实际醒转 **17.64ms**
//! （worst 47ms），WAL 单线程同步写 18.29ms/op（fsync 地板仅 0.90ms）。
//!
//! 修复：WAL 存活期间把系统定时器粒度提升到 1ms（`timeBeginPeriod(1)`）。
//! 零依赖 FFI（winmm.dll 稳定 C ABI，与 bitcask storage_strategy/profile.rs
//! 的 GlobalMemoryStatusEx 同款直声明先例）。
//!
//! 语义：**进程级全局、引用计数**——多 WAL 实例（主 WAL + checkpoint WAL
//! + 测试并发构造）只在首个持有时提升、最后一个释放时恢复。非 Windows
//! 平台为空操作。`timeBeginPeriod` 的进程级生效由系统按“进程内最小请求
//! 值”仲裁，与其它库（音频/浏览器内核常驻提升）天然共存。

use std::sync::atomic::{AtomicU32, Ordering};

/// 活跃 guard 计数（0 = 未提升）。timeBeginPeriod/timeEndPeriod 必须成对，
/// 计数保证嵌套安全。
static ACTIVE: AtomicU32 = AtomicU32::new(0);

/// RAII 定时器粒度提升。drop 时计数归零才恢复系统默认。
pub(crate) struct TimerResolutionGuard {
    _private: (),
}

impl TimerResolutionGuard {
    pub(crate) fn acquire() -> Self {
        let prev = ACTIVE.fetch_add(1, Ordering::SeqCst);
        if prev == 0 {
            raise_resolution();
        }
        Self { _private: () }
    }
}

impl Drop for TimerResolutionGuard {
    fn drop(&mut self) {
        let prev = ACTIVE.fetch_sub(1, Ordering::SeqCst);
        if prev == 1 {
            restore_resolution();
        }
    }
}

#[cfg(windows)]
fn raise_resolution() {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn timeBeginPeriod(ms: u32) -> u32;
    }
    // 返回值非 0（TIMERR_NOCANDO）仅表示请求粒度不支持——1ms 是所有现代
    // Windows 支持的值；失败不致命（等待粒度维持默认，功能不受影响，
    // 性能回到修复前），静默降级。
    // SAFETY: winmm.dll 稳定 C ABI；timeBeginPeriod 仅接收 u32 粒度参数、无指针输入，
    // 不存在非法内存访问。忽略返回值（_）安全——失败仅影响等待粒度，不影响正确性。
    unsafe { let _ = timeBeginPeriod(1); }
}

#[cfg(windows)]
fn restore_resolution() {
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn timeEndPeriod(ms: u32) -> u32;
    }
    // SAFETY: 与 raise_resolution 同源——winmm.dll 稳定 C ABI，timeEndPeriod 仅接收
    // u32 粒度参数、无指针输入；与 timeBeginPeriod(1) 成对调用恢复系统默认，无 UB。
    unsafe { let _ = timeEndPeriod(1); }
}

#[cfg(not(windows))]
fn raise_resolution() {}
#[cfg(not(windows))]
fn restore_resolution() {}

#[cfg(test)]
mod tests {
    use super::*;

    /// 引用计数成对性：嵌套 acquire/drop 后计数归零，不泄漏提升状态。
    #[test]
    fn guard_refcount_balanced() {
        assert_eq!(ACTIVE.load(Ordering::SeqCst), 0, "测试起始应无活跃 guard");
        {
            let _g1 = TimerResolutionGuard::acquire();
            assert_eq!(ACTIVE.load(Ordering::SeqCst), 1);
            {
                let _g2 = TimerResolutionGuard::acquire();
                assert_eq!(ACTIVE.load(Ordering::SeqCst), 2);
            }
            assert_eq!(ACTIVE.load(Ordering::SeqCst), 1, "嵌套 drop 不提前恢复");
        }
        assert_eq!(ACTIVE.load(Ordering::SeqCst), 0, "全部 drop 后计数归零");
    }
}
