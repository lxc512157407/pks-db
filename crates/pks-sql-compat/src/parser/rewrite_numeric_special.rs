//! numeric ±Infinity/NaN 字面量的类型降级改写（pg-olap-gap-map §修复路线②）。
//!
//! 背景：PG 14+ 的 numeric 支持 `'Infinity'`/`'NaN'` 特殊值，其上聚合的
//! NaN 传播语义（如 `var_pop('inf'::numeric)` = NaN）依赖 infinity 参与的
//! 算术。Arrow Decimal128（i128 底座）**无法表示 inf/nan**——字面量 cast 在
//! 常量折叠与执行期都会失败（pg-regress 580+ 处）。
//!
//! 语义论证：inf/NaN **没有数字精度可言**，降级到 Float64 不丢失任何有效
//! 数字，且 Float64 的 inf/NaN 算术（inf-inf=NaN、聚合 NaN 传播）与 PG
//! numeric 的特殊值算术行为一致——`var_pop(Infinity)` 两边都得 NaN。
//! 因此：字符串字面量内容为 inf/infinity/nan 变体且目标类型为 numeric 时，
//! 把 cast 目标降级为 `double precision`。
//!
//! 窄化边界：仅 `'<special>'::numeric` 与 `CAST('<special>' AS NUMERIC)`
//! 两种形态；普通数字字面量（有精度含义）零动作；列引用不受影响。

/// 判定字符串字面量内容是否为 numeric 特殊值（去引号后大小写不敏感）。
fn is_special_numeric_literal(content: &str) -> bool {
    let t = content.trim();
    let t = t.strip_prefix(['+', '-']).unwrap_or(t);
    matches!(
        t.to_ascii_lowercase().as_str(),
        "inf" | "infinity" | "nan"
    )
}

/// 改写 `'<special>'::numeric` 与 `CAST('<special>' AS NUMERIC)` 为
/// `double precision` cast。返回 (新串, 是否改动)。
pub fn rewrite_numeric_special_literals(sql: &str) -> String {
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len() + 64);
    let mut i = 0usize;
    let mut changed = false;

    while i < n {
        if b[i] == b'\'' {
            // 提取完整字符串字面量（'' 转义）
            let start = i;
            let mut j = i + 1;
            let mut content = String::new();
            while j < n {
                if b[j] == b'\'' {
                    if j + 1 < n && b[j + 1] == b'\'' {
                        content.push('\'');
                        j += 2;
                        continue;
                    }
                    break;
                }
                content.push(b[j] as char);
                j += 1;
            }
            if j >= n {
                // 未闭合：原样拷贝剩余
                out.push_str(&sql[start..]);
                return out;
            }
            let lit_end = j + 1; // 含闭引号
            if is_special_numeric_literal(&content) {
                // 前瞻：`::numeric` 或 ` AS NUMERIC`
                let mut k = lit_end;
                while k < n && (b[k] as char).is_ascii_whitespace() {
                    k += 1;
                }
                let is_double_colon =
                    k + 9 <= n && b[k..k + 9].eq_ignore_ascii_case(b"::numeric")
                        && (k + 9 >= n
                            || !(b[k + 9].is_ascii_alphanumeric() || b[k + 9] == b'_'));
                // CAST 形态：字面量后 ` AS NUMERIC`（词边界，后续可为 `)` 或其它）
                let mut is_cast_num = false;
                if !is_double_colon {
                    let mut w = k;
                    if w + 2 <= n && b[w..w + 2].eq_ignore_ascii_case(b"AS") {
                        w += 2;
                        while w < n && (b[w] as char).is_ascii_whitespace() {
                            w += 1;
                        }
                        if w + 7 <= n && b[w..w + 7].eq_ignore_ascii_case(b"NUMERIC") {
                            let after = w + 7;
                            is_cast_num = after >= n
                                || !(b[after].is_ascii_alphanumeric() || b[after] == b'_');
                            if is_cast_num {
                                // 保留字面量，替换其后 `AS NUMERIC`
                                out.push_str(&sql[start..lit_end]);
                                out.push_str(" AS DOUBLE PRECISION");
                                i = after;
                                changed = true;
                                continue;
                            }
                        }
                    }
                }
                if is_double_colon {
                    out.push_str(&sql[start..lit_end]);
                    out.push_str("::double precision");
                    i = k + 9;
                    changed = true;
                    continue;
                }
            }
            // 非 special：原样拷贝整个字面量
            out.push_str(&sql[start..lit_end]);
            i = lit_end;
            continue;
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

    #[test]
    fn rewrites_double_colon_numeric() {
        assert_eq!(
            rewrite_numeric_special_literals("SELECT var_pop('inf'::numeric)"),
            "SELECT var_pop('inf'::double precision)"
        );
        assert_eq!(
            rewrite_numeric_special_literals("SELECT 'Infinity'::NUMERIC + 1"),
            "SELECT 'Infinity'::double precision + 1"
        );
        assert_eq!(
            rewrite_numeric_special_literals("SELECT '-inf'::numeric"),
            "SELECT '-inf'::double precision"
        );
    }

    #[test]
    fn rewrites_cast_form() {
        assert_eq!(
            rewrite_numeric_special_literals("SELECT CAST('nan' AS NUMERIC)"),
            "SELECT CAST('nan' AS DOUBLE PRECISION)"
        );
    }

    #[test]
    fn zero_action_on_plain_numbers() {
        let sql = "SELECT '123'::numeric, CAST('4.5' AS NUMERIC), col1::numeric";
        assert_eq!(rewrite_numeric_special_literals(sql), sql);
    }

    #[test]
    fn zero_action_without_numeric_target() {
        let sql = "SELECT 'inf'::float8, 'inf'";
        assert_eq!(rewrite_numeric_special_literals(sql), sql);
    }

    #[test]
    fn word_boundary_no_false_hit() {
        // numeric_col 不应命中
        let sql = "SELECT 'inf'::numeric_col";
        assert_eq!(rewrite_numeric_special_literals(sql), sql);
    }
}
