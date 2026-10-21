use super::*;
pub(crate) fn is_range_op(op: &str) -> bool {
    matches!(op, "$lt" | "$lte" | "$gt" | "$gte")
}

/// 数值列判断——范围算子仅对这些 FieldType 安全下推。
pub(crate) fn is_numeric_field(ft: &FieldType) -> bool {
    matches!(ft, FieldType::I64 | FieldType::F64 | FieldType::Decimal { .. })
}

/// 把可下推的 filter（等值 + 范围）收集为 DSQP 过滤格式。
///
/// - 等值用**裸值** `{col: val}`（两后端都接受裸值等值；PaxBackend 不识别 `{$eq}`）。
/// - 范围用对象形式 `{col: {"$gte": n}}`（两后端经 `protocol::parse_filter` 都识别 $gt/$gte/$lt/$lte/$ne）。
///   PaxBackend 范围逐行过滤已修复（此前整块返回），故范围下推现可安全启用。
///
/// **同列多 filter 一律跳过**（与 `supports_filters_pushdown` 一致）：DSQP 格式一列只能一个算子，
/// 合并会丢条件（BETWEEN→`$gte`+`$lte`、NOT IN→多个 `$ne`）。同列多 filter 交 DataFusion 兜底。
///
/// **范围算子仅限数值列**（与 `supports_filters_pushdown` 一致）：非数值列（String/Date/…）的范围
/// 谓词在存储层 `parse_numeric_op` 无法解析字符串字面量 → 降级 Eq(Null) → 0 行。跳过后交 DataFusion 兜底。
pub(crate) fn build_push_filters(
    filters: &[Expr],
    fields: &[FieldDef],
) -> HashMap<String, serde_json::Value> {
    let parsed: Vec<Option<(String, String, serde_json::Value)>> =
        filters.iter().map(try_push_filter).collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (c, _, _) in parsed.iter().flatten() {
        *counts.entry(c.clone()).or_default() += 1;
    }
    let field_types: HashMap<&str, &FieldType> = fields
        .iter()
        .map(|f| (f.name.as_str(), &f.field_type))
        .collect();
    let mut map = HashMap::new();
    for (col, op, val) in parsed.into_iter().flatten() {
        if counts.get(&col) != Some(&1) {
            continue; // 同列多 op：存储无法表达，跳过（DataFusion 兜底）
        }
        if is_range_op(&op)
            && !field_types
                .get(col.as_str())
                .is_some_and(|ft| is_numeric_field(ft))
        {
            continue; // 非数值列范围算子：存储层会降级为 Eq(Null)，跳过交 DataFusion 兜底
        }
        if op == "$eq" {
            map.insert(col, val); // 裸值等值
        } else {
            map.insert(col, serde_json::json!({ op: val }));
        }
    }
    map
}

/// scan() 查询路径的等值下推集合：只保留可安全下推的 `$eq` 点查。
///
/// 与 [build_push_filters] 共用排除规则（同列多 op 跳过），但只放行 $eq——
/// 范围谓词低选择性时全表行化代价高，改走列直出 + DataFusion FilterExec。
/// $eq 也可能被同列多 op 排除（如 `c = 5 AND c > 3`），此时同样跳过。
pub(crate) fn build_eq_filters(filters: &[Expr]) -> HashMap<String, serde_json::Value> {
    let parsed: Vec<Option<(String, String, serde_json::Value)>> =
        filters.iter().map(try_push_filter).collect();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (c, _, _) in parsed.iter().flatten() {
        *counts.entry(c.clone()).or_default() += 1;
    }
    let mut map = HashMap::new();
    for (col, op, val) in parsed.into_iter().flatten() {
        if op == "$eq" && counts.get(&col) == Some(&1) {
            map.insert(col, val);
        }
    }
    map
}

/// plan30：从 DataFusion 茓词提取块剪枝 RangeHint。
///
/// 与 eq 点查路径互斥（eq_filters 非空时列直出不执行）——本函数只服务列直出
/// 分支的 `scan_columns_pruned`。规则（plan30 §4 W3 修订版）：
/// - **同列多算子合并取交集**（`>= a AND <= b` = BETWEEN 展开 → low=a + high=b；
///   同侧多界取更紧者）。"同列单算子"是 eq 下推的 DSQP 格式约束，RangeHint
///   自带 low/high 双槽不受此限。
/// - **数值列与字符串列都参与**：字符串走 UTF-8 字典序（`YYYY-MM-DD` 定长格式
///   字典序 = 时间序；Arrow Utf8 比较同为字节序，正确性无条件成立）。
/// - `$eq` 供双侧 Inclusive 点区间；`$ne` 不产界；`$in`/函数/字面量在左等
///   不产 hint（保守多扫不算错）。
/// - Decimal 字面量：ScalarValue::Decimal128 带 scale → NumericOrStr::Decimal128
///   （i128 精确比）；字符串列的 Decimal 字面量走 Str 分支（字典序）。
///
/// hints 是剪枝提示不是过滤承诺：过滤权威在 DataFusion FilterExec。

pub(crate) fn try_push_filter(expr: &Expr) -> Option<(String, String, serde_json::Value)> {
    let (col, op, value, _lit) = try_push_filter_with_scalar(expr)?;
    Some((col, op, value))
}

/// [try_push_filter] 的完整版：额外携带 `ScalarValue`（Decimal128 等 JSON 表达
/// 不了的类型从这里取——plan30 RangeHint 的 Decimal 精确界依赖它）。
pub(crate) fn try_push_filter_with_scalar(
    expr: &Expr,
) -> Option<(String, String, serde_json::Value, &ScalarValue)> {
    let Expr::BinaryExpr(be) = expr else {
        return None;
    };
    let op_str = match be.op {
        Operator::Eq => "$eq",
        Operator::NotEq => "$ne",
        Operator::Lt => "$lt",
        Operator::LtEq => "$lte",
        Operator::Gt => "$gt",
        Operator::GtEq => "$gte",
        _ => return None,
    };
    let (col, scalar) = match (be.left.as_ref(), be.right.as_ref()) {
        (Expr::Column(c), Expr::Literal(s, _)) => (c.name.clone(), s),
        _ => return None, // 字面量在左 / 非列-字面量 → 不下推
    };
    // Decimal128：JSON 无 i128——值槽放 canonical 十进制字符串（字面量同 scale
    // 格式化）。eq_json 的 Decimal128×String 分支按 scale 精确 parse 比对
    // （250.00 == unscaled 25000@2），Str 行（未旋转热区）走字符串等值分支——
    // 两种行形态都命中。此前 json!("") 占位使 $eq 点查下推恒 0 行（下推声明
    // Exact 后 DataFusion 不再兜底过滤——probe 恒假 = 静默吞掉全部结果）。
    let value = match scalar {
        ScalarValue::Decimal128(Some(v), _, scale) => {
            serde_json::json!(pks_common::decimal::format_decimal_i128(*v, *scale as u8))
        }
        _ => scalar_to_json(scalar)?,
    };
    Some((col, op_str.to_string(), value, scalar))
}

/// `ScalarValue` → JSON（仅常见标量类型且非 NULL；NULL/其它 → None 不下推）。
pub(crate) fn scalar_to_json(sv: &ScalarValue) -> Option<serde_json::Value> {
    match sv {
        ScalarValue::Int64(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Int32(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Float64(Some(v)) => {
            // ±inf/NaN 经 json! 折叠成 null——落 canonical 字符串
            // （"inf"/"-inf"/"NaN"），eq_json 的 F64×String 分支按数值解析
            // （2026-09-13 infinity_test 'inf'::FLOAT 下推实锤）。
            if v.is_finite() {
                Some(serde_json::json!(v))
            } else {
                Some(serde_json::json!(format!("{v}")))
            }
        }
        ScalarValue::Float32(Some(v)) => {
            if v.is_finite() {
                Some(serde_json::json!(v))
            } else {
                Some(serde_json::json!(format!("{v}")))
            }
        }
        ScalarValue::Utf8(Some(v)) | ScalarValue::LargeUtf8(Some(v)) => Some(serde_json::json!(v)),
        ScalarValue::Boolean(Some(v)) => Some(serde_json::json!(v)),
        // Date32 日序数（BATCH-15 七期起支持）：**DSQP 过滤值槽必须回写
        // ISO 串**——存储热区 date 列是 `CompactValue::SmallStr("1957-04-09")`，
        // 数值探针走 eq_json 的 Str×Number 分支按数值 parse 失败 → `$eq`
        // 点查 0 行；而该谓词已声明 Exact（provider_trait.rs），FilterExec
        // 被删除，静默吞掉全部结果（BATCH-104 §一 B 面 CTE/派生 15 条
        // mismatch 实锤）。范围界剪枝不受此槽影响：build_range_hints 的
        // Date 臂从 ScalarValue 直取日序数（与 Decimal128 的"占位 + 直取"
        // 同模式）。
        ScalarValue::Date32(Some(v)) => Some(serde_json::json!(
            crate::datafusion::arrow_conv::days_to_iso(*v)
        )),
        _ => None,
    }
}

#[cfg(all(test, feature = "sql-compat"))]
mod range_hint_date_tests {
    use super::*;
    use datafusion::common::ScalarValue;
    use pks_common::entity::{FieldDef, FieldType};
    use pks_common::storage_backend::{NumericOrStr, RangeBound};

    fn date_field() -> FieldDef {
        FieldDef {
            name: "l_shipdate".into(),
            field_type: FieldType::Date,
            ..Default::default()
        }
    }

    fn between_expr() -> Expr {
        // l_shipdate >= '1996-01-01' AND l_shipdate < '1996-04-01'
        let c = |s: &str| Expr::Column(datafusion::common::Column::from_name(s));
        let lit = |s: &str| Expr::Literal(ScalarValue::Utf8(Some(s.into())), None);
        Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
            Box::new(Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
                Box::new(c("l_shipdate")),
                Operator::GtEq,
                Box::new(lit("1996-01-01")),
            ))),
            Operator::And,
            Box::new(Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
                Box::new(c("l_shipdate")),
                Operator::Lt,
                Box::new(lit("1996-04-01")),
            ))),
        ))
    }

    /// BATCH-15 七期：Date 列 ISO 串范围谓词必须产 hint（此前落 _ => None，
    /// Q15 日期窗口谓词不剪枝 2346 块全扫）。双界取交集：low=Inclusive(10957)
    /// high=Exclusive(11051)（iso_to_days 的 Hinnant 日序数）。
    #[test]
    fn date_between_produces_hint_bounds() {
        let fields = vec![date_field()];
        let hints = build_range_hints(&[between_expr()], &fields);
        let h = hints.get("l_shipdate").expect("Date 范围谓词应产 hint");
        match (&h.low, &h.high) {
            (
                Some(RangeBound::Inclusive(NumericOrStr::I64(lo))),
                Some(RangeBound::Exclusive(NumericOrStr::I64(hi))),
            ) => {
                assert_eq!(*lo, crate::datafusion::arrow_conv::iso_to_days("1996-01-01").unwrap() as i64);
                assert_eq!(*hi, crate::datafusion::arrow_conv::iso_to_days("1996-04-01").unwrap() as i64);
            }
            other => panic!("双界形态不符: {other:?}"),
        }
    }

    /// Date32 字面量形态（DF 优化器 coerce 后）同产界。
    #[test]
    fn date32_literal_produces_bound() {
        let fields = vec![date_field()];
        let expr = Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
            Box::new(Expr::Column(datafusion::common::Column::from_name("l_shipdate"))),
            Operator::GtEq,
            Box::new(Expr::Literal(
                ScalarValue::Date32(Some(10_957)),
                None,
            )),
        ));
        let hints = build_range_hints(&[expr], &fields);
        match hints.get("l_shipdate").and_then(|h| h.low.as_ref()) {
            Some(RangeBound::Inclusive(NumericOrStr::I64(v))) => assert_eq!(*v, 10_957),
            other => panic!("Date32 字面量应产 Inclusive(I64) 低界: {other:?}"),
        }
    }

    /// 转换失败（非 ISO 串）不产界——保守放行不剪块。
    #[test]
    fn date_garbage_string_no_hint() {
        let fields = vec![date_field()];
        let expr = Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr::new(
            Box::new(Expr::Column(datafusion::common::Column::from_name("l_shipdate"))),
            Operator::GtEq,
            Box::new(Expr::Literal(ScalarValue::Utf8(Some("not-a-date".into())), None)),
        ));
        let hints = build_range_hints(&[expr], &fields);
        assert!(hints.get("l_shipdate").is_none(), "坏字面量不产 hint");
    }

    /// BATCH-15 七期 e2e：真实库 + Date 列 + 范围查询——断言 zone 剪枝计数器
    /// 前进（skipped > 0），锁死"hint 产出 → 扫描层消费"全链路而非仅 hint 形态。
    /// pks-resp WIP 阻塞全仓 bench 期间，本测是剪枝生效的行为级证明
    /// （SQL 路由链与 tpch_bench 同源：DF 优化器 → filters 下推 → hint 提取）。
    #[tokio::test]
    async fn date_range_query_skips_blocks_e2e() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open"));
        let router = crate::router::PksSqlRouter::new(std::sync::Arc::clone(&db));
        let admin = Some(crate::auth::Principal::super_admin("zone-e2e"));
        let run = |sql: &'static str| {
            let router = &router;
            let admin = admin.clone();
            async move {
                crate::auth::scope_principal(admin, router.execute(sql))
                    .await
                    .expect("sql ok")
            }
        };
        run("CREATE TABLE ev (id BIGINT PRIMARY KEY, shipdate DATE)").await;
        // 20000 行：日序数 10900..（1999-12-XX 起），>8192 成多块，块间日期离散。
        // 每批 800 行（SQL 解析器 token 上限 10000——5000 值/批会撞表达式深度保护）
        for b in 0..25 {
            let mut sql = String::from("INSERT INTO ev VALUES ");
            for i in 0..800 {
                if i > 0 {
                    sql.push(',');
                }
                sql.push_str(&format!("({}, {})", b * 800 + i, 10900 + b * 800 + i));
            }
            run(Box::leak(sql.into_boxed_str())).await;
        }
        pks_storage::pax_backend::utils::zone_map_reset();
        let before = pks_storage::pax_backend::utils::zone_map_snapshot();
        let _ = run("SELECT count(*) FROM ev WHERE shipdate >= '2030-01-01' AND shipdate < '2030-02-01'")
            .await;
        let after = pks_storage::pax_backend::utils::zone_map_snapshot();
        let (checked, skipped) = (after.0 - before.0, after.1 - before.0);
        let _ = (checked, skipped);
        assert!(after.0 - before.0 > 0, "剪枝计数器未前进——扫描没走 hint 路径");
        assert!(after.1 - before.1 > 0, "窗口查询未剪任何块（skipped=0）——Date hint 链路仍断");
    }

    /// 反向断言（BATCH-15 七期收口必测）：**高命中窗口不得误剪**。
    /// 背景：TPC-H 首轮 bench 显示 Q1（`shipdate <= '1998-09-02'` 命中 98% 行）
    /// zone 1172/1172 全剪——聚合查询恒返 1 行，行数验证掩盖潜在误剪。
    /// 本测断言：大窗口查询值正确（sum 覆盖全部插入行）且未剪块。
    #[tokio::test]
    async fn date_wide_window_no_false_pruning() {
        let db = std::sync::Arc::new(crate::engine::PksDb::open_memory().expect("open"));
        let router = crate::router::PksSqlRouter::new(std::sync::Arc::clone(&db));
        let admin = Some(crate::auth::Principal::super_admin("zone-rev"));
        let run = |sql: &'static str| {
            let router = &router;
            let admin = admin.clone();
            async move {
                crate::auth::scope_principal(admin, router.execute_rows(sql))
                    .await
                    .expect("sql ok")
            }
        };
        let run_ok = |sql: &'static str| {
            let router = &router;
            let admin = admin.clone();
            async move {
                crate::auth::scope_principal(admin, router.execute(sql))
                    .await
                    .expect("sql ok")
            }
        };
        run_ok("CREATE TABLE ev2 (id BIGINT PRIMARY KEY, shipdate DATE, v BIGINT)").await;
        // 3 批 × 800 行：日序数 10900+（1999-12-xx 起），v=1 便于 sum 断言
        for b in 0..3 {
            let mut sql = String::from("INSERT INTO ev2 VALUES ");
            for i in 0..800 {
                if i > 0 {
                    sql.push(',');
                }
                sql.push_str(&format!("({}, {}, 1)", b * 800 + i, 10900 + b * 800 + i));
            }
            run_ok(Box::leak(sql.into_boxed_str())).await;
        }
        // 全域大窗口（命中 100%）：sum(v) 必须等于 2400 且不得剪块
        pks_storage::pax_backend::utils::zone_map_reset();
        let rows = run("SELECT count(*) AS cnt, sum(v) AS total FROM ev2 WHERE shipdate >= '1999-01-01' AND shipdate < '2100-01-01'").await;
        let (checked, skipped) = pks_storage::pax_backend::utils::zone_map_snapshot();
        let cnt = rows[0].get("cnt").and_then(|v| v.as_i64()).unwrap_or(-1);
        let sum = rows[0].get("total").and_then(|v| v.as_i64()).unwrap_or(-1);
        assert_eq!((cnt, sum), (2400, 2400), "大窗口查询值错——误剪实锤（count={cnt}, sum={sum}）");
        assert_eq!(skipped, 0, "100% 命中窗口剪了 {skipped} 块——zone_overlaps_hint 判定缺陷");
        let _ = checked;
    }
}

