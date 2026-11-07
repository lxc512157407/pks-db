//! plan70 ③ BC→timestamp 范围修复（2026-10-25）
//!
//! ## 根因（双段，均实锤）
//!
//! 1. **会话时区被 RESET 打落（主因）**：horology.slt L772 `RESET TIME ZONE`
//!    穿透到 DataFusion 兜底（router 的 RESET 拦截只取 ObjectName 的
//!    `last()` = "zone"，匹配不上 "timezone"——sqlparser 把两词形态解析为
//!    `ConfigurationParameter(["TIME","ZONE"])`），DF 原生 reset 把
//!    `execution.time_zone` 重置为默认 **None** → 其后所有 `::timestamptz`
//!    cast 退化为 naive `Timestamp(ns, None)`（DF55 planner：cast 目标 tz
//!    完全取会话配置）。修复在 router 侧（route.rs RESET 分支全段点 join），
//!    本文件做第二重硬化。
//! 2. **i64 纳秒域过窄**：`'X'::date::timestamptz` 等 cast 目标被 DF 默认成
//!    `Timestamp(Nanosecond, _)`。ns 域仅覆盖 ±1677~2262 年，BC 日期
//!    （-4713 年）或极端远年（3000+）落在其外 → `Cannot cast Date32 value
//!    -2440588 to Timestamp(ns): converted value exceeds the representable
//!    i64 range`（horology.slt L2137 实锚；-2440588 = JDN 0 = 4714-11-24
//!    BC 的正确 Date32 值，非截断）。
//!
//! ## 修复
//!
//! **Fix 1（根因，router 侧）**：`RESET TIME ZONE` 拦截补全——route.rs RESET
//! 分支改全段点 join（"time.zone"），语句不再穿透 DF，`execution.time_zone`
//! 恒为初值 `Some("+00:00")`，::timestamptz cast 保持带 tz。
//!
//! **Fix 2（本规则，范围修复）**：把 timestamptz 的 `ns` cast 目标重写到 `µs`。
//! 引擎的 timestamp/timestamptz 规范类型本就是微秒：
//! - `arrow_conv/schema.rs`：`TimestampTz → Timestamp(Microsecond, Some(tz))`
//! - `arrow_conv/builders_var.rs`：naive 列 schema 同为 `Timestamp(µs, None)`
//! - `make_timestamptz.rs` / `at_time_zone.rs` / `pg_time_fns.rs` 等 UDF 返回 µs
//! - 全链路（显示 `to_json`、线协议 `pgwire`/`mywire`）对 ns/µs 单位无关
//!
//! µs 域扩至 ±2.9e5 年，容纳 BC 日期与 PG 合法远年（294276 AD 内），且对齐
//! PG 时间戳精度（µs）。改动幂等（只 ns→µs、永不在反向），优化器 fixpoint
//! 收敛；显示/线协议/存储/算术均已兼容 µs，零回归。
//!
//! ## 边界：**不**改写 naive `Timestamp(ns, None)`（2026-10-25 实证回退）
//!
//! 曾把规则扩展到 naive cast（`::timestamp` 及 tz 退化形态），ledger 实跑
//! （`target/slt-ledger-horology-fix1`）暴露 4 条回归：`date ± time` 算术的
//! timestamp 侧被改 µs 后与 ns 时长内核不兼容——
//! `Invalid timestamp arithmetic operation: Timestamp(µs) + Duration(ns)`
//! （horology.slt L417/L442/L546/L551，此前均 pass）。且 naive 扩展对语料
//! 零收益：BC/远年 naive cast 的失败点在 arrow 字符串解析（负年 ISO 拒收）
//! 或 µs 域仍溢出（2202020 年 6.9e19 µs > i64），与 ns 域同为诚实报错
//! （忠实 PG `date out of range`）。故规则收窄回 Some(tz)-only；naive 路径
//! 维持 DF 原生 ns 语义，由 Fix 1 保证语料路径永不退化到 naive。
//!
//! ## 例外：**比较运算的 naive ns cast** 收编（2026-11-06 重评，时间深水①）
//!
//! plan70 triage 挂账的 L2148/L2153（`'4714-11-24 BC'::date <
//! '2020-10-05'::timestamptz`）在 `iso_date_part` 落地后重评：DF planner 对
//! date × timestamptz 比较做类型提升，把 date 侧 cast 成 **naive
//! `Timestamp(ns)`**——BC 日期溢出 ns 域（`Cannot cast Date32 value
//! -2440588 to Timestamp(ns)`，ledger 指纹 ×2 实锚）。与旧回退的破面
//! （`date ± time` **算术**）不同：比较的隐式 cast 是 planner 注入的、
//! 不在算术位上——把**比较算子直接操作数**中的 naive ns cast 重写 µs：
//! - 不触碰算术链（`Timestamp(µs) + Duration(ns)` 冲突不再可能）；
//! - date vs timestamptz 比较里另一侧是带 tz 的 µs cast（已被主规则改写），
//!   naive µs vs tz µs 的比较内核可 coerce（同单位跨 tz）；
//! - BC 日期落入 µs 域 → 比较正常求值（修 2 条，预期零破）。
//! 若 ledger 实跑再现算术冲突回归，回滚本节并重新挂账（判据同 triage）。

use datafusion::arrow::datatypes::{DataType, TimeUnit};
use datafusion::common::tree_node::{Transformed, TreeNode};
use datafusion::common::Result;
use datafusion::logical_expr::Cast;
use datafusion::logical_expr::Expr;
use datafusion::logical_expr::LogicalPlan;
use datafusion::logical_expr::Operator;
use datafusion::optimizer::{OptimizerConfig, OptimizerRule};
use std::sync::Arc as StdArc;

/// 仅当 cast 目标是 `Timestamp(Nanosecond, Some(_))`（timestamptz）时，
/// 把单位从 ns 改成 µs；其余表达式原样返回（`Transformed::no`）。
///
/// **naive `Timestamp(ns, None)` 刻意不动**（2026-10-25 实证回退）：改 µs 会
/// 令 `date ± time` 算术踩 `Timestamp(µs) + Duration(ns)` 内核不兼容
/// （horology.slt L417/L442/L546/L551 回归实锤），且对语料零收益——naive
/// 远年/BC 的失败在字符串解析或 µs 域仍溢出，同为诚实报错。详见模块头。
///
/// DF54/55 的 `Cast` 目标类型藏在 `field: FieldRef`（`Cast::new` 入参仍是
/// `DataType`），故先经 `field.data_type()` 判定、再 `Cast::new` 重建。
pub(crate) fn retarget_timestamptz_cast_ns_to_us(e: Expr) -> Result<Transformed<Expr>> {
    // 借用 `e` 判定，避免部分移动导致 fallthrough 无法归还原值；
    // 命中时克隆 `cast.expr`（Box<Expr> 可 Clone）重建为 µs cast。
    let rebuilt = if let Expr::Cast(cast) = &e {
        if let DataType::Timestamp(TimeUnit::Nanosecond, Some(tz)) = cast.field.data_type() {
            let new_dt = DataType::Timestamp(TimeUnit::Microsecond, Some(tz.clone()));
            Some(Expr::Cast(Cast::new(cast.expr.clone(), new_dt)))
        } else {
            None
        }
    } else {
        None
    };
    match rebuilt {
        Some(n) => Ok(Transformed::yes(n)),
        None => Ok(Transformed::no(e)),
    }
}

/// 时间深水①（2026-11-06 重评）：比较算子直接操作数的 naive ns cast → µs。
///
/// 限定**比较类** BinaryExpr（= <> < <= > >=）的左右操作数上的
/// `Cast(_, Timestamp(ns, None))`——这是 planner 对 date × timestamptz 比较
/// 注入的类型提升（L2148/L2153 溢出源）。算术位（± 等）的 naive cast
/// **不在本函数触达范围**（transform_down 到 BinaryExpr 节点后只重建其
/// left/right 的直接 Cast，不递归改写算术子树——旧回退的破面）。
pub(crate) fn retarget_comparison_naive_ns_cast_to_us(e: Expr) -> Result<Transformed<Expr>> {
    let Expr::BinaryExpr(bin) = &e else {
        return Ok(Transformed::no(e));
    };
    let is_comparison = matches!(
        bin.op,
        Operator::Eq
            | Operator::NotEq
            | Operator::Lt
            | Operator::LtEq
            | Operator::Gt
            | Operator::GtEq
    );
    if !is_comparison {
        return Ok(Transformed::no(e));
    }
    let rewrite_operand = |op: &Expr| -> Option<Expr> {
        if let Expr::Cast(cast) = op
            && let DataType::Timestamp(TimeUnit::Nanosecond, None) = cast.field.data_type()
        {
            let new_dt = DataType::Timestamp(TimeUnit::Microsecond, None);
            Some(Expr::Cast(Cast::new(cast.expr.clone(), new_dt)))
        } else {
            None
        }
    };
    let new_left = rewrite_operand(&bin.left);
    let new_right = rewrite_operand(&bin.right);
    if new_left.is_none() && new_right.is_none() {
        return Ok(Transformed::no(e));
    }
    let rebuilt = Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
        Box::new(new_left.unwrap_or_else(|| *bin.left.clone())),
        bin.op,
        Box::new(new_right.unwrap_or_else(|| *bin.right.clone())),
    ));
    Ok(Transformed::yes(rebuilt))
}

/// plan70 ③：timestamp cast 目标 ns→µs 重写规则（挂在 simplify_expressions 之前）。
#[derive(Debug, Default)]
pub struct TimestamptzMicrosCastRule;

impl OptimizerRule for TimestamptzMicrosCastRule {
    fn name(&self) -> &str {
        "timestamptz_micros_cast"
    }

    fn supports_rewrite(&self) -> bool {
        true
    }

    fn rewrite(
        &self,
        plan: LogicalPlan,
        _config: &dyn OptimizerConfig,
    ) -> Result<Transformed<LogicalPlan>> {
        plan.transform_up(|node| {
            node.map_expressions(|expr| {
                let tz_pass = expr.transform_up(retarget_timestamptz_cast_ns_to_us)?;
                let cmp_pass = tz_pass
                    .data
                    .transform_down(retarget_comparison_naive_ns_cast_to_us)?;
                Ok(Transformed::new(
                    cmp_pass.data,
                    tz_pass.transformed || cmp_pass.transformed,
                    datafusion::common::tree_node::TreeNodeRecursion::Continue,
                ))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::datatypes::DataType as ArrowDt;
    use datafusion::logical_expr::lit;

    fn tz_ts(unit: TimeUnit) -> Expr {
        Expr::Cast(Cast::new(
            Box::new(lit("x")),
            ArrowDt::Timestamp(unit, Some(StdArc::from("+00:00"))),
        ))
    }

    #[test]
    fn retargets_ns_tz_cast_to_micros() {
        let e = tz_ts(TimeUnit::Nanosecond);
        let out = retarget_timestamptz_cast_ns_to_us(e).unwrap();
        assert!(out.transformed, "ns tz cast 必须被改写");
        match out.data {
            Expr::Cast(cast) => assert_eq!(
                cast.field.data_type(),
                &ArrowDt::Timestamp(TimeUnit::Microsecond, Some(StdArc::from("+00:00"))),
                "目标单位必须为 µs"
            ),
            other => panic!("期望改写后仍 Cast，得到 {other:?}"),
        }
    }

    /// plan70 ③ 边界钉（2026-10-25 实证回退）：naive ns cast **不**在本规则
    /// 范围。曾扩展至 naive，ledger 实跑暴露 `date ± time` 算术回归
    /// （Timestamp(µs) + Duration(ns) 内核不兼容，horology.slt
    /// L417/L442/L546/L551）且零语料收益，故收窄。naive 远年/BC 的失败
    /// （字符串负年解析拒 / µs 域仍溢出）与 ns 域同为诚实报错，忠实 PG。
    #[test]
    fn leaves_naive_ns_cast_untouched() {
        let e = Expr::Cast(Cast::new(
            Box::new(lit("x")),
            ArrowDt::Timestamp(TimeUnit::Nanosecond, None),
        ));
        let out = retarget_timestamptz_cast_ns_to_us(e).unwrap();
        assert!(!out.transformed, "naive ns cast 不在本规则范围");
    }

    #[test]
    fn leaves_existing_micros_cast_untouched() {
        let e = tz_ts(TimeUnit::Microsecond);
        let out = retarget_timestamptz_cast_ns_to_us(e).unwrap();
        assert!(!out.transformed, "已是 µs 的 cast 必须幂等不动");
    }

    /// 非 timestamp cast（如 Date32→Date32、Utf8→Int32）零扰动。
    #[test]
    fn leaves_non_timestamp_cast_untouched() {
        let e = Expr::Cast(Cast::new(Box::new(lit("2020-01-01")), ArrowDt::Date32));
        let out = retarget_timestamptz_cast_ns_to_us(e).unwrap();
        assert!(!out.transformed, "非 timestamp cast 不得改写");
    }

    #[test]
    fn rule_name_is_stable() {
        assert_eq!(TimestamptzMicrosCastRule.name(), "timestamptz_micros_cast");
    }
}

#[cfg(test)]
mod integration_tests {
    use crate::context::PksSessionContext;
    use crate::engine::PksDb;
    use datafusion::arrow::util::pretty::pretty_format_batches;

    /// plan70 ③ 实弹验证（feature 无关）：远年 ISO 日期经 `::date::timestamptz`
    /// 双 cast 不再因 i64 纳秒域溢出而失败。3000-01-01 的 Date32 折算纳秒已
    /// 超 i64 上界，µs 域可容纳——直接走 PksSessionContext（含
    /// TimestamptzMicrosCastRule 优化器规则），验证规则确实被触发且 ns→µs
    /// 重写使执行成功。
    #[tokio::test]
    async fn far_future_date_to_timestamptz_succeeds() {
        let db = PksDb::open_memory().expect("open_memory");
        let ctx = PksSessionContext::new(&db);
        let batches = ctx
            .sql("SELECT '3000-01-01'::date::timestamptz")
            .await
            .expect("plan+exec far-future timestamptz cast (µs 域须容纳 3000 年)");
        let formatted = pretty_format_batches(&batches).unwrap().to_string();
        assert!(
            formatted.contains("3000"),
            "年份 3000 必须出现在结果中：{formatted}"
        );
    }

    /// plan70 ③ BC 端到端（需 sql-compat：BC 字面量归一化在改写层）。
    /// `'4714-11-24 BC'::date::timestamptz`：改写层先把 BC 年号折成天文记年
    /// `-4713-11-24`（`parse_bc_date_to_iso`），本规则再把 `date→timestamptz`
    /// 的 ns cast 改 µs，使 Date32(-2440588) 不再溢出。BC 显示渲染（"4714 LMT
    /// BC"）属 ③ 挂账项，此处只断言「执行成功且日期 11-24 被保留」。
    #[cfg(feature = "sql-compat")]
    #[tokio::test]
    async fn bc_date_to_timestamptz_executes() {
        let db = PksDb::open_memory().expect("open_memory");
        let ctx = PksSessionContext::new(&db);
        let batches = ctx
            .sql("SELECT '4714-11-24 BC'::date::timestamptz")
            .await
            .expect("plan+exec BC timestamptz cast (µs 域须容纳 BC 年)");
        let formatted = pretty_format_batches(&batches).unwrap().to_string();
        assert!(
            formatted.contains("-4713-11-24"),
            "BC 日期须为正解天文记年 -4713-11-24（日 24 不得被截断）：{formatted}"
        );
    }

    /// plan70 ③ 诊断：走 corpus runner 的**真实入口** `PksSqlRouter::execute`
    /// （router → route → PksSessionContext::sql），确认 ns→µs 规则在完整路径
    /// 下也触发。若此测试仍溢出而 `bc_date_to_timestamptz_executes` 通过，说明
    /// router 路径有别于直连 `PksSessionContext::sql`，需追查 route 是否绕过规则。
    #[cfg(feature = "sql-compat")]
    #[tokio::test]
    async fn bc_date_to_timestamptz_via_router_executes() {
        use crate::datafusion::PksSqlRouter;
        use crate::datafusion::RouteResult;
        let db = std::sync::Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(db);
        let res = router
            .execute("SELECT '4714-11-24 BC'::date::timestamptz")
            .await
            .expect("router execute BC timestamptz cast");
        let batches = match res {
            RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => b,
            other => panic!("unexpected route result: got non-DataFusion variant"),
        };
        let formatted = pretty_format_batches(&batches).unwrap().to_string();
        assert!(
            formatted.contains("-4713-11-24"),
            "router 路径 BC 日期须为 -4713-11-24：{formatted}"
        );
    }

    /// plan70 ③ **回归主线**（horology.slt L2137 实景）：corpus 路径是
    /// `SET TIME ZONE …` → `RESET TIME ZONE` → BC 查询。此前 `RESET TIME ZONE`
    /// 穿透 DF 把 `execution.time_zone` 打落 None → BC cast 退化成 naive ns →
    /// i64 溢出。router 侧拦截修复后（route.rs RESET 分支全段点 join），
    /// RESET 后 cast 仍带 Some(tz)，ns→µs 规则照常触发，BC 查询必须成功。
    #[cfg(feature = "sql-compat")]
    #[tokio::test]
    async fn bc_timestamptz_survives_reset_time_zone() {
        use crate::datafusion::PksSqlRouter;
        use crate::datafusion::RouteResult;
        let db = std::sync::Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(db);
        // L751/L772 序列：SET（POSIX TZ 串 pks-common 拒收，如实报错，与
        // corpus 的 stmt_err 记账相容）+ RESET（必须被 router 拦截，不得
        // 穿透 DF 打落 execution.time_zone）。
        let _ = router.execute("SET TIME ZONE 'CST7CDT,M4.1.0,M10.5.0'").await;
        router
            .execute("RESET TIME ZONE")
            .await
            .expect("RESET TIME ZONE 必须被 router 收编");
        let res = router
            .execute("SELECT '4714-11-24 BC'::date::timestamptz")
            .await
            .expect("RESET TIME ZONE 后 BC timestamptz cast 不得溢出");
        let batches = match res {
            RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => b,
            other => panic!("unexpected route result: got non-DataFusion variant"),
        };
        let formatted = pretty_format_batches(&batches).unwrap().to_string();
        assert!(
            formatted.contains("-4713-11-24"),
            "RESET 后 BC 日期须为 -4713-11-24：{formatted}"
        );
    }

    /// plan70 ③ PG 忠实性钉子：远年（2202020-10-05）date→timestamp cast 在
    /// ns 域即溢出 i64（6.9e22 ns）→ 必须报错，忠实复现 PG `date out of
    /// range for timestamp`（horology.slt L2112/L2125）——防止未来"扩域"
    /// 改动把 PG 的 range error 洗成静默错误值。naive 路径不扩 µs（见模块头
    /// 边界节：date±time 算术回归实证），故此处钉的是 ns 域诚实报错。
    #[cfg(feature = "sql-compat")]
    #[tokio::test]
    async fn far_future_naive_timestamp_still_errors() {
        let db = PksDb::open_memory().expect("open_memory");
        let ctx = PksSessionContext::new(&db);
        let err = ctx
            .sql("SELECT '2202020-10-05'::date::timestamp")
            .await
            .expect_err("2202020 年超出 PG 合法 timestamp 域，必须报错");
        assert!(
            err.to_string().contains("representable i64 range"),
            "报错须为域溢出指纹，得到：{err}"
        );
    }
}

#[cfg(test)]
mod bc_comparison_probe_tests {
    use super::*;
    use crate::router::PksSqlRouter;
    use crate::router::RouteResult;
    use std::sync::Arc;
    use crate::engine::PksDb;

    /// L2148/2153 重评收口（时间深水①）：BC date × timestamptz 比较经
    /// `retarget_comparison_naive_ns_cast_to_us`（比较算子直接操作数的
    /// naive ns cast → µs）后正常求值——BC 日期落 µs 域，PG 语义 `t`。
    #[tokio::test]
    async fn bc_date_vs_timestamptz_comparison() {
        let db = Arc::new(PksDb::open_memory().expect("open_memory"));
        let router = PksSqlRouter::new(Arc::clone(&db));
        let out = router
            .execute("SELECT '4714-11-24 BC'::date < '2020-10-05'::timestamptz as t")
            .await
            .expect("比较经 µs 重写后不得再抛 ns cast 溢出");
        let text = match &out {
            RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
                let batch = b.first().expect("结果 batch");
                let col = batch.column(0);
                let v = col
                    .as_any()
                    .downcast_ref::<datafusion::arrow::array::BooleanArray>()
                    .expect("比较结果为 Boolean 列");
                format!("{:?}", v.value(0))
            }
            RouteResult::Dsqp(resp) => format!("{:?}", resp.data),
            RouteResult::Multi(_) => "multi".into(),
        };
        assert_eq!(text, "true", "BC 日期 < 2020 年，PG 语义为 t；实际: {text}");

        // L2153 对称面（>= 方向，date 侧）——同经 µs 重写。
        let out = router
            .execute("SELECT '2020-10-05'::timestamptz >= '4714-11-24 BC'::date as t")
            .await
            .expect("date 侧对称比较通");
        let text = match &out {
            RouteResult::DataFusion(b) | RouteResult::DataFusionCacheHit(b) => {
                let batch = b.first().expect("结果 batch");
                let v = batch
                    .column(0)
                    .as_any()
                    .downcast_ref::<datafusion::arrow::array::BooleanArray>()
                    .expect("Boolean 列");
                format!("{:?}", v.value(0))
            }
            RouteResult::Dsqp(resp) => format!("{:?}", resp.data),
            RouteResult::Multi(_) => "multi".into(),
        };
        assert_eq!(text, "true", "对称方向 PG 语义 t；实际: {text}");

        // **不在本规则范围**（时间深水②，triage 挂账原判不变）：naive
        // timestamp 侧的 BC 比较（L2158/2163 `'4714-11-24 BC'::timestamp`）
        // 死在**字符串解析层**（Arrow 拒收负年 '-4713-...'，ParseError）——
        // 比 planner cast 更早，µs 重写救不了。锚定该边界防误判已修。
        let naive_bc = router
            .execute("SELECT '4714-11-24 BC'::timestamp < '2020-10-05'::timestamptz as t")
            .await;
        match naive_bc {
            Err(e) => assert!(
                e.to_string().contains("parsing") || e.to_string().contains("ParseError"),
                "naive BC 应在解析层报错（深水②锚），实得: {e}"
            ),
            Ok(_) => panic!("naive BC 若已能执行说明深水②已解——应移除本锚并扩 µs 规则"),
        }

        // 远年对照（horology L2112 族 PG 真值 = date out of range 报错）：
        // 2202020 年超 i64 µs 域——µs 重写后仍报错（域指纹），忠实 PG，
        // 不得静默产出错误值。
        let far = router
            .execute("SELECT '2202020-10-05'::date > '2020-10-05'::timestamptz as t")
            .await;
        assert!(
            far.is_err(),
            "远年超域必须报错（PG date out of range），不得静默值"
        );
    }
}
