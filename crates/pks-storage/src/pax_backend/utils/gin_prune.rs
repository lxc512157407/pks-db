//! C-2 GIN 候选率仪表（与 zone_map 计数器同款范式：全局原子 + 快照）。
//!
//! 与 [`super::zone_map`] 的 checked/skipped 同构，区别在计量单位：
//! zone_map 计**块**数，GIN 计**行**数——`?`/`@>` 谓词经 `GinProbe`
//! 剪枝后关心的是「候选行 / 扫描行」这个比值（倒排索引选择率）。
//!
//! 口径：
//! - `GIN_CANDIDATE_ROWS`：进入 GIN 必要条件判定的行数（stable 块 = 块行数，
//!   delta 尾块 = 尾块行数，探测缺席时不计）；
//! - `GIN_PRUNED_ROWS`：其中被判定为必假而剪掉的行数。
//!
//! 剪枝是**必要条件**过滤，`pruned / candidate` 即剪枝率下界（候选行仍由
//! FilterExec 兜底终判，故该值是「至少省掉这么多行」而非最终行数。

use std::sync::atomic::{AtomicU64, Ordering};

static GIN_CANDIDATE_ROWS: AtomicU64 = AtomicU64::new(0);
static GIN_PRUNED_ROWS: AtomicU64 = AtomicU64::new(0);

/// 快照：(candidate_rows, pruned_rows)
pub fn gin_prune_snapshot() -> (u64, u64) {
    (
        GIN_CANDIDATE_ROWS.load(Ordering::Relaxed),
        GIN_PRUNED_ROWS.load(Ordering::Relaxed),
    )
}

/// 登记一次 GIN 剪枝判定：`candidates` 行进入判定、`pruned` 行被剪掉。
#[inline]
pub fn gin_prune_record(candidates: u64, pruned: u64) {
    if candidates == 0 {
        return;
    }
    GIN_CANDIDATE_ROWS.fetch_add(candidates, Ordering::Relaxed);
    GIN_PRUNED_ROWS.fetch_add(pruned, Ordering::Relaxed);
}

/// 重置计数器（测试/基准起跑前调用，避免跨轮污染）。
pub fn gin_prune_reset() {
    GIN_CANDIDATE_ROWS.store(0, Ordering::Relaxed);
    GIN_PRUNED_ROWS.store(0, Ordering::Relaxed);
}