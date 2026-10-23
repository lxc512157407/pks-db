//! DECIMAL(38) 超域整数字面量的显式 cast 改写（plan54 §4.2④ 纠正候选落地）。
//!
//! 背景：`99999999999999999999999999999999999999::DECIMAL(38,0) + 1` 在
//! DataFusion 的 decimal coercion 下（DECIMAL(38)+Int64 需要 precision 58 >
//! 38，fallthrough 到 Float64——`datafusion-expr-common binary.rs` 的
//! numerical_coercion，Spark 同款规则）**静默提升 Float64 且尾数丢失**
//! （输出 99999999999999997748809823456034029569 ≠ 精确 1e38+1）。PG 语义
//! 是「超 numeric 精度报错」——静默错值比报错更糟（plan54:241 实测定级）。
//!
//! 语义论证：**38 位及以上整数字面量**在 DECIMAL 语境下已贴近/越过 i128×
//! scale 域，参与 DECIMAL 运算必然触发上述 coercion。改写为显式
//! `CAST(<literal> AS DECIMAL(38,0))` 后：域内值照常；域外值 DF cast 在
//! 常量折叠期即报错（DataFusion 的 cast overflow 检查）——把「静默失真」
//! 变成「响亮报错」，与 PG 对齐。纯整数字面量窄化判定（38+ 位、无小数点/
//! 指数），普通数字零动作；列引用/参数不受影响。
//!
//! 窄化边界：仅裸整数字面量（`\d{38,}`，前后非数字）且后随 `::DECIMAL`/
//! `::NUMERIC`（任意精度声明）形态——其它语境的 38+ 位整数（如已挂在
//! float 字面量、字符串内）零动作。数量级 rare（TPC-H/语料零命中）。

/// 38 位整数的下界（DECIMAL(38) 上界 1e38-1 为 38 个 9）。
const DECIMAL38_MIN_DIGITS: usize = 38;

/// 判定 `sql[i..]` 起始处是否为 ≥38 位的裸整数字面量，返回其长度。
/// 前置条件：`sql[i]` 是数字。后随字母/数字/下划线/小数点 ⇒ 非纯整数
/// （float/标识符）返回 None。
fn long_int_literal_len(sql: &str, i: usize) -> Option<usize> {
    let b = sql.as_bytes();
    let n = b.len();
    if !b[i].is_ascii_digit() {
        return None;
    }
    let mut j = i;
    while j < n && b[j].is_ascii_digit() {
        j += 1;
    }
    if j - i < DECIMAL38_MIN_DIGITS {
        return None;
    }
    // 后随字符须非数字触达的延续（数字已被吃尽）：字母/下划线/`.` ⇒ 非
    // 纯整数语境（标识符或 float 字面量），不动作
    if j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
        return None;
    }
    if j < n && b[j] == b'.' {
        return None;
    }
    Some(j - i)
}

/// 前瞻 `::DECIMAL`/`::NUMERIC`（大小写不敏感，词边界）。命中返回 cast
/// 声明尾偏移。
fn double_colon_decimal_end(sql: &str, after: usize) -> Option<usize> {
    let b = sql.as_bytes();
    let n = b.len();
    let mut k = after;
    while k < n && (b[k] as char).is_ascii_whitespace() {
        k += 1;
    }
    if k + 2 > n || &b[k..k + 2] != b"::" {
        return None;
    }
    let t = k + 2;
    let rest = &sql[t..];
    let lower = rest.to_ascii_lowercase();
    for kw in ["decimal", "numeric"] {
        if lower.starts_with(kw) {
            let after_kw = t + kw.len();
            // 词边界：后随字母/数字 ⇒ 是更长标识符（如 decimals），不算
            if after_kw >= n
                || !(b[after_kw].is_ascii_alphanumeric() || b[after_kw] == b'_')
            {
                return Some(after_kw);
            }
        }
    }
    None
}

/// 改写 `<38+位整数>::DECIMAL|NUMERIC[...]` 为
/// `CAST(<整数> AS DECIMAL(38,0))::<原精度声明>`——让 DF cast 在常量折叠期
/// 对域外值响亮报错（域内值行为不变）。返回 (新串, 是否改动)。
pub fn rewrite_decimal_overflow_literals(sql: &str) -> String {
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len() + 64);
    let mut i = 0usize;
    let mut changed = false;

    while i < n {
        // 字符串字面量整段跳过（内容里的数字不动作）
        if b[i] == b'\'' {
            let mut j = i + 1;
            while j < n {
                if b[j] == b'\'' {
                    if j + 1 < n && b[j + 1] == b'\'' {
                        j += 2;
                        continue;
                    }
                    break;
                }
                j += 1;
            }
            let end = (j + 1).min(n);
            out.push_str(&sql[i..end]);
            i = end;
            continue;
        }
        if b[i].is_ascii_digit()
            && let Some(len) = long_int_literal_len(sql, i)
        {
            let lit_end = i + len;
            if let Some(decl_end) = double_colon_decimal_end(sql, lit_end) {
                // 改写：CAST(literal AS DECIMAL(38,0)) + 原精度声明尾巴
                // （`::DECIMAL(38,2)` 保留——对 38,0 的值再 cast 到声明精度
                // 由 DF 求值，超声明精度照常报错，PG 同款）
                let tail = &sql[lit_end..decl_end];
                out.push_str("CAST(");
                out.push_str(&sql[i..lit_end]);
                out.push_str(" AS DECIMAL(38,0))");
                out.push_str(tail);
                i = decl_end;
                changed = true;
                continue;
            }
        }
        out.push(b[i] as char);
        i += 1;
    }
    if changed {
        out
    } else {
        sql.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIG38: &str = "99999999999999999999999999999999999999"; // 38 个 9
    const BIG39: &str = "999999999999999999999999999999999999999"; // 39 个 9

    #[test]
    fn big_int_with_decimal_cast_is_rewritten() {
        let sql = format!("SELECT {BIG38}::DECIMAL(38,0) + 1");
        let out = rewrite_decimal_overflow_literals(&sql);
        assert!(
            out.contains(&format!("CAST({BIG38} AS DECIMAL(38,0))")),
            "{out}"
        );
        assert!(out.ends_with("+ 1"), "{out}");
    }

    #[test]
    fn short_int_and_plain_int_untouched() {
        // 37 位（域内）+ DECIMAL cast：不触发改写
        let inner37 = "9999999999999999999999999999999999999"; // 37 个 9
        let sql = format!("SELECT {inner37}::DECIMAL(38,0)");
        assert_eq!(rewrite_decimal_overflow_literals(&sql), sql);
        // 普通小整数零动作
        assert_eq!(
            rewrite_decimal_overflow_literals("SELECT 1 + 2"),
            "SELECT 1 + 2"
        );
    }

    #[test]
    fn float_and_identifier_and_string_untouched() {
        // 38+ 位后随 `.` = float 字面量，不动作
        let f = format!("SELECT {BIG38}.5");
        assert_eq!(rewrite_decimal_overflow_literals(&f), f);
        // 38+ 位后随字母 = 标识符，不动作
        let id = format!("SELECT col{BIG38}");
        assert_eq!(rewrite_decimal_overflow_literals(&id), id);
        // 字符串内容不动作
        let s = format!("SELECT '{BIG38}'");
        assert_eq!(rewrite_decimal_overflow_literals(&s), s);
    }

    #[test]
    fn numeric_keyword_and_case_insensitive() {
        let sql = format!("SELECT {BIG39}::numeric");
        let out = rewrite_decimal_overflow_literals(&sql);
        assert!(out.contains(&format!("CAST({BIG39} AS DECIMAL(38,0))")), "{out}");
        let sql = format!("SELECT {BIG39}::Decimal(30,2)");
        let out = rewrite_decimal_overflow_literals(&sql);
        assert!(
            out.contains(&format!("CAST({BIG39} AS DECIMAL(38,0))::Decimal(30,2)")),
            "{out}"
        );
    }
}

#[cfg(test)]
mod diag_tests {
    use super::*;
    #[test]
    fn diag_e2e_sql() {
        let sql = "SELECT 99999999999999999999999999999999999999::DECIMAL(38,0) + 1 AS v";
        let out = rewrite_decimal_overflow_literals(sql);
        println!("IN : {sql}");
        println!("OUT: {out}");
        assert_ne!(out, sql);
    }
}
