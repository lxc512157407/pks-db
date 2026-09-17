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



// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod impact_tests {
    use super::*;

    /// Impact::to_json 四字段
    #[test]
    fn impact_to_json_fields() {
        let imp = Impact {
            table: "orders".into(),
            estimated_rows: 12345,
            reversibility: "irreversible",
            delete_mode: true,
        };
        let j = imp.to_json();
        assert_eq!(j["table"], "orders");
        assert_eq!(j["estimated_rows"], 12345);
        assert_eq!(j["reversibility"], "irreversible");
        assert_eq!(j["delete_mode"], true);
    }

    /// recheck：actual ≤ snapshot → Within
    #[test]
    fn recheck_within_when_shrunk() {
        let tol = TocTouTolerance::default();
        assert!(matches!(
            recheck(100, 50, &tol),
            RecheckVerdict::Within
        ));
    }

    /// recheck：超出但在容差内 → WithinTolerance
    #[test]
    fn recheck_within_tolerance() {
        let tol = TocTouTolerance::default(); // ratio=0.1, min_rows=1
        // snapshot=100：allowed = ceil(10)=10；delta=5 ≤ 10
        assert!(matches!(
            recheck(100, 105, &tol),
            RecheckVerdict::WithinTolerance
        ));
    }

    /// recheck：小快照绝对容差保底（min_rows=1）
    #[test]
    fn recheck_min_rows_floor() {
        let tol = TocTouTolerance::default();
        // snapshot=5：ceil(0.5)=0 → allowed=max(0,1)=1；delta=1 ≤ 1
        assert!(matches!(
            recheck(5, 6, &tol),
            RecheckVerdict::WithinTolerance
        ));
    }

    /// recheck：超出容差 → Exceeded
    #[test]
    fn recheck_exceeded() {
        let tol = TocTouTolerance::default();
        // snapshot=100：allowed=10；delta=50 > 10
        assert!(matches!(
            recheck(100, 150, &tol),
            RecheckVerdict::Exceeded
        ));
    }
}
