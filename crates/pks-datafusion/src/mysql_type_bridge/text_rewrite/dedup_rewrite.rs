//! 投影名去重（自 text_rewrite.rs 1:1 下移）：dedup_projection_names。

//! 文本预处理桥（自 mysql_type_bridge.rs 1:1 下沉）：BIT 算术 SQL 改写 + 投影名去重。

//! MySQL 类型兼容桥接（BATCH-43，语料战役 B41v2 台账三分法定矿；
//! BATCH-49 评审三轮修复：NULL 语义、值语义、挂载架构）。
//!
//! 病灶（101 全量 sweep 台账，2026-09-24）：
//! - `Cannot coerce arithmetic expression Binary + Int64` ×52：BIT 列算术
//!   探针（`a+0`，MTR 惯用）。
//! - 数值列 `IS TRUE/FALSE` 真值断言 ×15；`LIKE` 数值左操作数 ×4。
//!
//! **双层架构（BATCH-49 对拍实证拆定）**——两类病灶在 DF 管线的炸点不同：
//! - BIT/BINARY 算术：`Binary + Int64` 在 **SqlToRel 构造 Projection 求输出
//!   类型时即抛**（`create_logical_plan` 内部，`Expr::get_type` →
//!   `BinaryTypeCoercion::solve`）——analyzer/optimizer **任何规则形态都
//!   见不到该 plan**（三层探针实录：OptimizerRule 挂载位在其后 →
//!   AnalyzerRule 上链但 `analyze` 零触发 → `create_logical_plan` 直接
//!   Err）。该面由 **文本预处理层** 桥接（`PksSessionContext::sql` 的
//!   rewrite 链，`rewrite_bit_arith_text`）：`col+0` →
//!   `BIN_TO_NUM(CAST(col AS TEXT))+0`；位串字面量算术紧邻同理。
//! - 数值列 `IS TRUE/FALSE`、`LIKE` 数值左操作数：SqlToRel 不对谓词求
//!   算术类型（IsTrue/Like 恒 Boolean），**到得了 analyzer**——本规则
//!   （AnalyzerRule，插 type_coercion 之前）在此面生效。
//!
//! 值语义：BIT 列存储 = 位串 ASCII 文本（parser b'101'→'101' + translator
//! `Dt::Bit→FieldType::Bytes`）；MySQL `b'101'+0`=5（二进制位值）——
//! `BIN_TO_NUM`（Oracle 同名同语义）按基数 2 解析，非位串文本 → NULL。
//!
//! IS 谓词 NULL 语义（BATCH-49 修复）：IS TRUE/FALSE 恒不产 NULL
//! （`NULL IS NOT TRUE`=true）——`IS NOT TRUE/FALSE` 改写必须带
//! `OR (col IS NULL)` 分支，裸比较会错丢 NULL 行。
//!
//! 保守边界：规则只改写 DF 必然报错的类型组合；文本桥只匹配 Bytes 列/
//! 位串字面量的算术紧邻形态（词边界）——Bytes 列算术在本引擎必炸，
//! 改写只救不破。

use datafusion::arrow::datatypes::DataType;
use datafusion::common::tree_node::{Transformed, TreeNode};
use datafusion::common::{plan_err, Result, ScalarValue};
use datafusion::config::ConfigOptions;
use datafusion::logical_expr::expr::ScalarFunction;
use datafusion::logical_expr::expr_schema::ExprSchemable;
use datafusion::logical_expr::expr::BinaryExpr;
use datafusion::logical_expr::{
    ColumnarValue, Expr, LogicalPlan, Operator, ScalarFunctionArgs, ScalarUDF,
    ScalarUDFImpl, Signature, Volatility,
};
use datafusion::optimizer::analyzer::AnalyzerRule;
use std::sync::Arc;

/// 重复投影名消重（BATCH-49 49-🟠-13）：MySQL 允许重复别名/同推导名
/// 表达式并列（`select X as t, Y as t` / `select (NOT NULL) IS TRUE,
/// NOT (NULL IS TRUE)`——parser_precedence 9 条 + 448 实锤），DF 的
/// `validate_unique_names` 在 SqlToRel 构造 Projection 时直接拒绝（规则
/// 层不可达，同 BIT 算术模式）——本函数在文本预处理层消重。
///
/// 安全论证（只救不破）：仅给**推导名重复**的项（第 2+ 次出现）追加/
/// 改写别名，正常语句零动作；被改写的语句当前必炸。
/// 窄化边界：仅最外层 SELECT（子查询内重复不处理）；别名只认显式
/// `AS 裸标识符`（带引号别名/隐式别名跳过该项不改）；key = 别名或
/// 表达式规范化文本（去空白/括号/小写——覆盖 DF 对括号的规范化同名）。
pub(crate) fn dedup_projection_names(sql: &str) -> String {
    // 1. 定位最外层 SELECT（词边界，大小写不敏感；CTE/嵌套前置词跳过——
    //    MTR 实面为句首 select，窄化：仅处理首个顶层 select）
    let bytes = sql.as_bytes();
    let n = bytes.len();
    let find_kw = |from: usize, kw: &str| -> Option<usize> {
        let kb = kw.as_bytes();
        let mut i = from;
        while i + kb.len() <= n {
            if bytes[i..i + kb.len()].eq_ignore_ascii_case(kb) {
                let before_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                let after = i + kb.len();
                let after_ok = after >= n || !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_');
                if before_ok && after_ok {
                    return Some(i);
                }
            }
            i += 1;
        }
        None
    };
    let Some(sel_at) = find_kw(0, "select") else {
        return sql.to_string();
    };
    let mut list_start = sel_at + 6;
    // 跳过 DISTINCT/ALL
    for kw in ["distinct", "all"] {
        if let Some(k) = find_kw(list_start, kw) {
            if k == list_start {
                list_start = k + kw.len();
            }
        }
    }
    // 2. 投影区终点：括号深度 0 处的 FROM 关键字，或句尾（; 前）
    let (mut depth, mut in_str) = (0i32, 0u8);
    let mut list_end = n;
    let mut i = list_start;
    while i < n {
        let c = bytes[i];
        if in_str != 0 {
            if c == in_str {
                in_str = 0;
            }
        } else {
            match c {
                b'\'' | b'"' | b'`' => in_str = c,
                b'(' => depth += 1,
                b')' => depth -= 1,
                b';' if depth <= 0 => {
                    list_end = i;
                    break;
                }
                _ => {
                    // OLAP-2026-10-03 修复：预判字符必须大小写不敏感——原 `c == b'f'`
                    // 对大写 FROM 失明，终点扫描越过 FROM 把 GROUP BY 列吞进投影列表，
                    // `GROUP BY a.x, b.y` 的第二列被判重追加 `as __pks_dup2` 产出非法
                    // SQL（ParserError "found: as"）。小写 from 同样由 to_ascii_lowercase 覆盖。
                    if depth == 0
                        && c.to_ascii_lowercase() == b'f'
                        && find_kw(i, "from") == Some(i)
                    {
                        list_end = i;
                        break;
                    }
                }
            }
        }
        i += 1;
    }
    if list_end <= list_start {
        return sql.to_string();
    }
    // 3. 括号/引号感知按顶层逗号分割
    let list = &sql[list_start..list_end];
    let (mut depth, mut in_str) = (0i32, 0u8);
    let mut items: Vec<(usize, usize)> = Vec::new(); // (start, end) 相对 list
    let mut seg_start = 0usize;
    let b = list.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if in_str != 0 {
            if c == in_str {
                in_str = 0;
            }
        } else {
            match c {
                b'\'' | b'"' | b'`' => in_str = c,
                b'(' => depth += 1,
                b')' => depth -= 1,
                b',' if depth == 0 => {
                    items.push((seg_start, i));
                    seg_start = i + 1;
                }
                _ => {}
            }
        }
    }
    items.push((seg_start, list.len()));
    // 4. 计算各项 key（别名 or 规范化表达式），重复者消重
    let norm = |s: &str| -> String {
        s.chars()
            .filter(|c| !c.is_whitespace() && *c != '(' && *c != ')')
            .flat_map(|c| c.to_lowercase())
            .collect()
    };
    let alias_re = regex::Regex::new(r"(?i)\s+as\s+([A-Za-z_][A-Za-z0-9_]*)\s*$").ok();
    let mut seen: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut out_items: Vec<String> = Vec::with_capacity(items.len());
    let mut has_dup = false;
    for (s, e) in &items {
        let raw = &list[*s..*e];
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            out_items.push(raw.to_string());
            continue;
        }
        let (key, alias) = match &alias_re {
            Some(re) => match re.captures(trimmed) {
                Some(c) => (c[1].to_lowercase(), Some(c[1].to_string())),
                None => (norm(trimmed), None),
            },
            None => (norm(trimmed), None),
        };
        let cnt = seen.entry(key).and_modify(|c| *c += 1).or_insert(1);
        if *cnt > 1 {
            has_dup = true;
        }
        if *cnt == 1 {
            out_items.push(raw.to_string());
        } else {
            // 有别名 → 剥尾段后改名加序号；无别名 → 追加别名
            let new_item = match &alias {
                Some(a) => {
                    let expr = alias_re
                        .as_ref()
                        .unwrap()
                        .replace(trimmed, "")
                        .trim_end()
                        .to_string();
                    format!("{} as {}__{}", expr, a, cnt)
                }
                None => format!("{} as __pks_dup{}", trimmed, cnt),
            };
            // 原 raw 的尾随空白（项与 from/下一项的分隔）不带入 trimmed
            // 重建——补一个空格防粘连（t__2from 实锤）
            let trail = if raw.ends_with(char::is_whitespace) { " " } else { "" };
            out_items.push(format!("{}{}", new_item, trail));
        }
    }
    if !has_dup {
        // 零重复：原样返回（分割重建会扰动项间空白格式——正常语句零动作）
        return sql.to_string();
    }
    format!(
        "{}{}{}",
        &sql[..list_start],
        out_items.join(", "),
        &sql[list_end..]
    )
}
