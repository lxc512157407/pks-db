//! `mode() WITHIN GROUP (ORDER BY x)` 的文本改写（OLAP 追评 gap1）。
//!
//! 背景：DF 55 的 SqlToRel 对**无参** UDAF + WITHIN GROUP 形态先查
//! `fm.supports_within_group_clause()`，但无参调用在函数解析阶段拿不到
//! 聚合参数签名，被硬编码 builtin 名单拦下（"WITHIN GROUP is only
//! supported for ordered-set aggregate functions"，datafusion-sql
//! function.rs is_builtin_ordered_set 名单无 mode）。带参形态
//! （percentile_disc(0.5) WITHIN GROUP ...）不受影响。
//!
//! 改写：`mode() WITHIN GROUP (ORDER BY <expr>)` →
//! `mode(<expr>) WITHIN GROUP (ORDER BY <expr>)`——把排序列提升为显式
//! 首参后走 UDAF 正常解析；UDAF accumulator 取末参（排序列）聚合，
//! 首参重复无害（与 WITHIN GROUP 注入的排序列同源）。
//!
//! 窄化边界：仅 `mode` 后紧跟空参 `()` 且后随 `WITHIN GROUP` 的形态；
//! 其他 mode()（不存在于合法 SQL）零动作。

/// 改写 `mode() WITHIN GROUP (ORDER BY x)` 为带参形态。
pub fn rewrite_mode_within_group(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    if !upper.contains("MODE") || !upper.contains("WITHIN GROUP") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let n = b.len();

    fn word_at(b: &[u8], i: usize, n: usize, w: &[u8]) -> bool {
        i + w.len() <= n && b[i..i + w.len()].eq_ignore_ascii_case(w)
    }
    fn boundary_ok(b: &[u8], i: usize, wlen: usize) -> bool {
        let before_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let after = i + wlen;
        let after_ok = after >= b.len() || !(b[after].is_ascii_alphanumeric() || b[after] == b'_');
        before_ok && after_ok
    }

    let mut out = String::with_capacity(sql.len() + 32);
    let mut i = 0usize;
    let mut changed = false;
    while i < n {
        // 找 `mode` 词（词边界）
        if word_at(b, i, n, b"mode") && boundary_ok(b, i, 4) {
            // 前瞻：`mode` WS* `(` WS* `)` WS+ `WITHIN` WS+ `GROUP` WS* `(` ... `)`
            let mut j = i + 4;
            while j < n && (b[j] as char).is_ascii_whitespace() {
                j += 1;
            }
            if j < n && b[j] == b'(' {
                let mut k = j + 1;
                while k < n && (b[k] as char).is_ascii_whitespace() {
                    k += 1;
                }
                if k < n && b[k] == b')' {
                    // 空参确认；找 WITHIN GROUP
                    let mut w = k + 1;
                    while w < n && (b[w] as char).is_ascii_whitespace() {
                        w += 1;
                    }
                    if word_at(b, w, n, b"WITHIN") && boundary_ok(b, w, 6) {
                        let mut g = w + 6;
                        while g < n && (b[g] as char).is_ascii_whitespace() {
                            g += 1;
                        }
                        if word_at(b, g, n, b"GROUP") && boundary_ok(b, g, 5) {
                            let mut p = g + 5;
                            while p < n && (b[p] as char).is_ascii_whitespace() {
                                p += 1;
                            }
                            if p < n && b[p] == b'(' {
                                // 提取 ORDER BY 表达式到匹配 `)`
                                let mut depth = 1i32;
                                let mut q = p + 1;
                                let mut in_str = 0u8;
                                while q < n {
                                    let c = b[q];
                                    if in_str != 0 {
                                        if c == in_str {
                                            in_str = 0;
                                        }
                                    } else {
                                        match c {
                                            b'\'' | b'"' | b'`' => in_str = c,
                                            b'(' => depth += 1,
                                            b')' => {
                                                depth -= 1;
                                                if depth == 0 {
                                                    break;
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                    q += 1;
                                }
                                if q < n && depth == 0 {
                                    // 排序列 = 括号内去 ORDER BY 前缀的表达式
                                    let inner = &sql[p + 1..q];
                                    let expr = strip_order_by(inner.trim());
                                    if !expr.is_empty() {
                                        out.push_str("mode(");
                                        out.push_str(expr);
                                        out.push_str(")");
                                        // 只替换 mode() 空参段（到空参 ')' 为止），
                                        // WITHIN GROUP 子句原样保留在后续扫描中
                                        i = k + 1;
                                        changed = true;
                                        continue;
                                    }
                                }
                            }
                        }
                    }
                }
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

/// 去掉 `ORDER BY` 前缀（大小写不敏感），保留排序表达式本体。
fn strip_order_by(inner: &str) -> &str {
    let u = inner.to_ascii_uppercase();
    for prefix in ["ORDER BY", "ORDER   BY"] {
        if let Some(pos) = u.find(prefix) {
            // 只认头部（WS* ORDER WS+ BY WS+ expr）
            let head = &inner[..pos];
            if head.trim().is_empty() {
                return inner[pos + prefix.len()..].trim_start();
            }
        }
    }
    // 规范化处理 ORDER 与 BY 间任意空白：词法扫描
    let b = inner.as_bytes();
    let mut i = 0usize;
    while i < b.len() && (b[i] as char).is_ascii_whitespace() {
        i += 1;
    }
    if inner[i..].len() >= 5 && inner[i..i + 5].eq_ignore_ascii_case("ORDER") {
        let mut j = i + 5;
        while j < b.len() && (b[j] as char).is_ascii_whitespace() {
            j += 1;
        }
        if inner[j..].len() >= 2 && inner[j..j + 2].eq_ignore_ascii_case("BY") {
            return inner[j + 2..].trim_start();
        }
    }
    inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_bare_mode() {
        let sql = "SELECT mode() WITHIN GROUP (ORDER BY qty) FROM t";
        assert_eq!(
            rewrite_mode_within_group(sql),
            "SELECT mode(qty) WITHIN GROUP (ORDER BY qty) FROM t"
        );
    }

    #[test]
    fn no_action_without_within_group() {
        let sql = "SELECT mode FROM t";
        assert_eq!(rewrite_mode_within_group(sql), sql);
    }

    #[test]
    fn qualified_column() {
        let sql = "SELECT mode() WITHIN GROUP (ORDER BY a.qty) FROM t a";
        assert_eq!(
            rewrite_mode_within_group(sql),
            "SELECT mode(a.qty) WITHIN GROUP (ORDER BY a.qty) FROM t a"
        );
    }
}

#[cfg(test)]
mod matrix_probe_tests {
    use super::*;

    #[test]
    fn matrix_exact_sql() {
        let sql = "SELECT mode() WITHIN GROUP (ORDER BY qty) FROM _olap_sales";
        assert_eq!(
            rewrite_mode_within_group(sql),
            "SELECT mode(qty) WITHIN GROUP (ORDER BY qty) FROM _olap_sales"
        );
    }
}
