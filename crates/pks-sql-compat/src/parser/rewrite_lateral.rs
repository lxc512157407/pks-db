//! LATERAL 改写器（批次 A，2026-10-21）。
//!
//! DF 55 物理计划不支持相关列（探针：OuterReferenceColumn ... Physical plan
//! does not support）——PG 9.3+/MySQL 8.0.14+ 标配的 LATERAL 在 PKS 当前形态下
//! 直接报 not implemented。本改写做"兜底"（审计 §七 口径：根治等 DF 上游）：
//!
//! 1. `LATERAL (subquery)` 派生表 → `(subquery)`：剥 LATERAL 关键字，零语义变更；
//!    非相关形态即获解（PKS 支持派生表连接），相关形态仍由 DF 上游接管（探针
//!    已证 DF 对相关列报错，不会静默产出错误结果）。
//! 2. `LATERAL func(args)` 集合返回函数 → `func(args)`：复用 PKS 已有的 FROM 列表
//!    SRF 支持（unnest/generate_series，rewrite_table_function_column_aliases
//!    同款路径）——这是审计 §七 所述"LATERAL 函数 → unnest 展开"的等价落点。
//!
//! 相关子查询（top-N per group 等）的彻底解需 DF 上游支持相关列；本改写不擅自
//! 做易错的窗口函数改写，避免产出错误 SQL——相关形态仍由 DF 上游接管（审计
//! §七 已记"根治等 DF 上游"）。改写引号/注释感知、未命中零扰动。

pub fn rewrite_lateral(sql: &str) -> String {
    let u = sql.to_ascii_uppercase();
    if !u.contains("LATERAL") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    let mut in_squote = false;
    let mut in_dquote = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    while i < n {
        let ch = b[i];
        // 注释/引号感知（与 rewrite_pg_fulltext 同款）。
        if !in_block_comment && !in_dquote && !in_squote {
            if !in_line_comment && ch == b'-' && i + 1 < n && b[i + 1] == b'-' {
                in_line_comment = true;
                out.push(ch as char);
                i += 1;
                continue;
            }
            if !in_line_comment && ch == b'/' && i + 1 < n && b[i + 1] == b'*' {
                in_block_comment = true;
                out.push(ch as char);
                i += 1;
                continue;
            }
        }
        if in_line_comment {
            out.push(ch as char);
            if ch == b'\n' {
                in_line_comment = false;
            }
            i += 1;
            continue;
        }
        if in_block_comment {
            out.push(ch as char);
            if ch == b'*' && i + 1 < n && b[i + 1] == b'/' {
                in_block_comment = false;
                out.push(b[i + 1] as char);
                i += 2;
                continue;
            }
            i += 1;
            continue;
        }
        if !in_dquote && ch == b'\'' {
            in_squote = !in_squote;
            out.push(ch as char);
            i += 1;
            continue;
        }
        if !in_squote && ch == b'"' {
            in_dquote = !in_dquote;
            out.push(ch as char);
            i += 1;
            continue;
        }
        if in_squote || in_dquote {
            let c = sql[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
            continue;
        }
        // 探测 LATERAL 关键字（词边界）。注意 LATERAL 为 7 字母（L-A-T-E-R-A-L），
        // 长度须与字面量一致，否则会漏匹配（如误判 "LATERA" 而非 "LATERAL"）。
        const LATERAL_LEN: usize = 7;
        let word_boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        let is_lateral = word_boundary
            && i + LATERAL_LEN <= n
            && b[i..i + LATERAL_LEN].eq_ignore_ascii_case(b"LATERAL")
            && (i + LATERAL_LEN == n
                || !(b[i + LATERAL_LEN].is_ascii_alphanumeric() || b[i + LATERAL_LEN] == b'_'));
        if is_lateral {
            // 跳过 LATERAL 后的空白，看后续是否为表因子（'(' 或标识符 '('）。
            let mut k = i + LATERAL_LEN;
            while k < n && (b[k] == b' ' || b[k] == b'\t' || b[k] == b'\n' || b[k] == b'\r') {
                k += 1;
            }
            if next_is_table_factor(sql, k, n) {
                // 剥 LATERAL 关键字（保留其前导空白，由前文已拷贝的字符提供分隔）。
                i = k;
                continue;
            }
            // 非表因子跟随：原样保留 LATERAL（交下游诚实拒绝）。
        }
        let c = sql[i..].chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

/// 判断 `pos`（已跳过 LATERAL 后前导空白的位置）是否指向一个表因子：
/// - `'('` 派生表；
/// - 标识符（含引号标识符）紧跟 `'('` 集合返回函数 / 函数式表因子。
/// 裸标识符（如 FROM / 普通列名）不算，避免误剥普通列名或关键字
/// （审计 `no_lateral_noop`：列名 `lateral` 不应被剥除）。
fn next_is_table_factor(sql: &str, mut k: usize, n: usize) -> bool {
    let b = sql.as_bytes();
    if k >= n {
        return false;
    }
    if b[k] == b'(' {
        return true;
    }
    if b[k].is_ascii_alphabetic() || b[k] == b'_' || b[k] == b'"' {
        // 跳过标识符：引号标识符跳到闭合引号后，普通标识符跳到词尾。
        if b[k] == b'"' {
            k += 1;
            while k < n && b[k] != b'"' {
                k += 1;
            }
            if k < n {
                k += 1; // 跳过闭合引号
            }
        } else {
            while k < n && (b[k].is_ascii_alphanumeric() || b[k] == b'_') {
                k += 1;
            }
        }
        // 跳过标识符后空白，看是否紧跟 '('（函数调用 / 派生表因子）。
        while k < n && (b[k] == b' ' || b[k] == b'\t' || b[k] == b'\n' || b[k] == b'\r') {
            k += 1;
        }
        return k < n && b[k] == b'(';
    }
    false
}

#[cfg(test)]
mod tests {
    use super::rewrite_lateral as rl;

    #[test]
    fn lateral_derived_table_stripped() {
        assert_eq!(
            rl("SELECT * FROM t1, LATERAL (SELECT x FROM t2) s"),
            "SELECT * FROM t1, (SELECT x FROM t2) s"
        );
    }

    #[test]
    fn lateral_derived_table_join_on() {
        assert_eq!(
            rl("SELECT * FROM t1 JOIN LATERAL (SELECT x FROM t2 WHERE t2.k = t1.k) s ON true"),
            "SELECT * FROM t1 JOIN (SELECT x FROM t2 WHERE t2.k = t1.k) s ON true"
        );
    }

    #[test]
    fn lateral_srf_function_stripped() {
        // LATERAL 集合返回函数 → 复用 FROM 列表 SRF（unnest/生成序列等同款路径）。
        assert_eq!(
            rl("SELECT * FROM t1, LATERAL generate_series(1, t1.n) g"),
            "SELECT * FROM t1, generate_series(1, t1.n) g"
        );
        assert_eq!(
            rl("SELECT * FROM t1, LATERAL my_srf(t1.id) f"),
            "SELECT * FROM t1, my_srf(t1.id) f"
        );
    }

    #[test]
    fn lateral_srf_in_join() {
        assert_eq!(
            rl("SELECT * FROM t1 JOIN LATERAL func(t1.x) f ON true"),
            "SELECT * FROM t1 JOIN func(t1.x) f ON true"
        );
    }

    #[test]
    fn no_lateral_noop() {
        let sql = "SELECT lateral FROM t WHERE x = 'LATERAL'";
        assert_eq!(rl(sql), sql);
    }

    #[test]
    fn lateral_in_string_literal_untouched() {
        assert_eq!(
            rl("SELECT 'JOIN LATERAL (x)' FROM t"),
            "SELECT 'JOIN LATERAL (x)' FROM t"
        );
    }

    #[test]
    fn lateral_quoted_identifier_preserved_as_table_factor() {
        // LATERAL 后跟引号标识符（表因子）→ 剥 LATERAL。
        assert_eq!(
            rl("SELECT * FROM t1, LATERAL \"my_set_fn\"(t1.x) f"),
            "SELECT * FROM t1, \"my_set_fn\"(t1.x) f"
        );
    }
}
