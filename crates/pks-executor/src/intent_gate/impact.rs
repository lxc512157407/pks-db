//! L2 影响预计算（DSQP v1.6 §10.3.16，plan37 S1）。
//!
//! pending_confirmation 响应的 `impact` 摘要与 TOCTOU recheck 基线。

use serde_json::{json, Value};

/// 影响摘要。
#[derive(Debug, Clone)]
pub struct Impact {
    pub table: String,
    pub estimated_rows: u64,
    /// "irreversible" | "reversible"（drop/restore 无条件不可逆；delete 依备份策略）
    pub reversibility: &'static str,
    /// 全表删除标记（delete 无 filters 路径）
    pub delete_mode: bool,
}

impl Impact {
    pub fn to_json(&self) -> Value {
        json!({
            "table": self.table,
            "estimated_rows": self.estimated_rows,
            "reversibility": self.reversibility,
            "delete_mode": self.delete_mode,
        })
    }
}

/// TOCTOU 复核（确认后、执行前）：
/// 容差默认「实际超出快照 ≤10% 且至少 1 行」放行 + 警告；超出拦截。
///
/// 注：复核与执行的临界区串行化由 gate 的调用方（executor 写路径）负责
/// （spec ADR-039「同事务或等价串行化」）；本函数只做数值判定。
#[derive(Debug, Clone, Copy)]
pub struct TocTouTolerance {
    /// 相对容差（0.1 = 10%）。
    pub ratio: f64,
    /// 绝对容差（行数；spec：至少 1 行）。
    pub min_rows: u64,
}

impl Default for TocTouTolerance {
    fn default() -> Self {
        Self {
            ratio: 0.10,
            min_rows: 1,
        }
    }
}

/// 复核结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecheckVerdict {
    /// 实际 ≤ 快照：放行。
    Within,
    /// 超出但在容差内：放行 + 警告审计。
    WithinTolerance,
    /// 超出容差：拦截 + token 作废。
    Exceeded,
}

pub fn recheck(snapshot_rows: u64, actual_rows: u64, tol: &TocTouTolerance) -> RecheckVerdict {
    if actual_rows <= snapshot_rows {
        return RecheckVerdict::Within;
    }
    let delta = actual_rows - snapshot_rows;
    let allowed = ((snapshot_rows as f64 * tol.ratio).ceil() as u64).max(tol.min_rows);
    if delta <= allowed {
        RecheckVerdict::WithinTolerance
    } else {
        RecheckVerdict::Exceeded
    }
}

