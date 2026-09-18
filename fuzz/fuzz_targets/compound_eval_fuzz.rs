//! Fuzz target: 复合查询表达式求值面（pks-executor）
//!
//! 模糊测试 executor 侧过滤表达式求值家族：
//! `parse_compound_conditions` / `parse_compound_conditions_from_value` →
//! `data_row_matches_conditions` / `value_matches_filter_op`（含 Like 正则转换、
//! Regex 线程缓存、AllOf 多算子、And/Or/Nor/Not 嵌套逻辑算子递归）。
//!
//! 目标：任意 JSON 条件规格 × 任意行 求值不 panic（栈深度由解析器守卫 +
//! 深度预检双兜底）；并钉死求值器代数不变式（Not 取反 / Nor 对偶 / 双重
//! 否定 / AllOf 单元素等价 / Like-NotLike 互补）。
//!
//! 运行（需 libFuzzer + nightly）：
//!   cargo +nightly fuzz run compound_eval_fuzz -- -runs=10000

#![no_main]

use libfuzzer_sys::fuzz_target;
use pks_executor::protocol::FilterOp;
use pks_executor::DsqpExecutor;
use serde_json::Value;
use std::collections::HashMap;

/// JSON 深度预检（与 filter_parse_fuzz 同款）：非递归扫描，防 serde_json
/// 递归解析在深度 >~1000 时栈溢出。
const MAX_JSON_DEPTH_PRECHECK: usize = 512;

fn precheck_json_depth(data: &[u8]) -> Result<(), ()> {
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape_next = false;

    for &b in data {
        if escape_next {
            escape_next = false;
            continue;
        }
        match b {
            b'\\' if in_string => escape_next = true,
            b'"' => in_string = !in_string,
            b'{' | b'[' if !in_string => {
                depth += 1;
                if depth > MAX_JSON_DEPTH_PRECHECK {
                    return Err(());
                }
            }
            b'}' | b']' if !in_string => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    Ok(())
}

/// 从 fuzz 输入造一行：顶层对象字段直接成行（封顶 16 字段防 OOM 级放大），
/// 非对象输入退化为单字段行。
fn build_row_from(v: &Value) -> HashMap<String, Value> {
    let mut row = HashMap::new();
    if let Some(obj) = v.as_object() {
        for (k, val) in obj.iter().take(16) {
            row.insert(k.clone(), val.clone());
        }
    }
    if row.is_empty() {
        row.insert("fuzz".to_string(), v.clone());
    }
    row
}

/// 代数不变式：Not 严格取反 / 双重否定还原（data_row 口径）
fn assert_not_invariants(row: &HashMap<String, Value>, field: &str, op: &FilterOp) {
    let single = vec![(field.to_string(), op.clone())];
    let base = DsqpExecutor::data_row_matches_conditions(row, &single);

    let negated = vec![(
        field.to_string(),
        FilterOp::Not(vec![(field.to_string(), op.clone())]),
    )];
    let neg = DsqpExecutor::data_row_matches_conditions(row, &negated);
    assert_ne!(base, neg, "Not 必须严格取反: field={field} op={op:?}");

    let double = vec![(
        field.to_string(),
        FilterOp::Not(vec![(
            field.to_string(),
            FilterOp::Not(vec![(field.to_string(), op.clone())]),
        )]),
    )];
    let dbl = DsqpExecutor::data_row_matches_conditions(row, &double);
    assert_eq!(base, dbl, "双重否定必须还原: field={field} op={op:?}");
}

/// 代数不变式：Nor 对偶 Or / And 单分支等价
fn assert_nor_or_invariants(row: &HashMap<String, Value>, branches: Vec<Vec<(String, FilterOp)>>) {
    let or_op = FilterOp::Or(branches.clone());
    let nor_op = FilterOp::Nor(branches.clone());
    let or_r = DsqpExecutor::data_row_matches_conditions(row, &[("x".into(), or_op)]);
    let nor_r = DsqpExecutor::data_row_matches_conditions(row, &[("x".into(), nor_op)]);
    assert_eq!(or_r, !nor_r, "Nor 必须对偶 Or");

    // And([b]) == b 本身
    for b in &branches {
        let and_one = FilterOp::And(vec![b.clone()]);
        let via_and = DsqpExecutor::data_row_matches_conditions(row, &[("x".into(), and_one)]);
        let direct = DsqpExecutor::data_row_matches_conditions(row, b);
        assert_eq!(via_and, direct, "And 单分支必须等价于分支本身");
    }
}

fuzz_target!(|data: &[u8]| {
    if precheck_json_depth(data).is_err() {
        return;
    }
    let Ok(v) = serde_json::from_slice::<Value>(data) else {
        return;
    };
    let row = build_row_from(&v);

    // 解析两口径（无前缀 / "t" 表前缀）——不 panic
    let conds = DsqpExecutor::parse_compound_conditions_from_value(&v);
    let conds_t = DsqpExecutor::parse_compound_conditions(&v, "t");

    // 整行求值不 panic
    let _ = DsqpExecutor::data_row_matches_conditions(&row, &conds);
    let _ = DsqpExecutor::data_row_matches_conditions(&row, &conds_t);

    // 逐条件求值 + 代数不变式
    for (field, op) in &conds {
        let val = row.get(field).cloned().unwrap_or(Value::Null);
        // 求值本身不 panic（Like 正则编译失败/Regex 缓存超限须静默降级）
        let _ = DsqpExecutor::value_matches_filter_op(&val, op);

        // AllOf([op]) == op
        let all_of = FilterOp::AllOf(vec![op.clone()]);
        let via_all = DsqpExecutor::value_matches_filter_op(&val, &all_of);
        let direct = DsqpExecutor::value_matches_filter_op(&val, op);
        assert_eq!(via_all, direct, "AllOf 单元素必须等价: op={op:?}");

        // 字符串值上 Like 与 NotLike 严格互补
        if val.is_string() {
            if let FilterOp::Like(p) = op {
                let like = DsqpExecutor::value_matches_filter_op(&val, op);
                let not_like =
                    DsqpExecutor::value_matches_filter_op(&val, &FilterOp::NotLike(p.clone()));
                assert_ne!(like, not_like, "Like/NotLike 必须互补: pattern={p:?}");
            }
        }

        assert_not_invariants(&row, field, op);

        // 嵌套逻辑分支（若 op 本身是逻辑算子）走 Nor/Or 对偶
        if let FilterOp::Or(branches) = op {
            assert_nor_or_invariants(&row, branches.clone());
        }
    }
});
