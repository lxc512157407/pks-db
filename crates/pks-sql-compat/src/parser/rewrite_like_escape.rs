//! 把 `X [NOT] [I]LIKE Y ESCAPE 'z'` 改写到 `pks_like` / `pks_ilike` UDF。
//!
//! DataFusion 内建 LIKE 仅支持反斜杠转义，任意转义符会报
//! "LIKE does not support escape_char other than the backslash"。本改写把所有 `ESCAPE` 形式
//! 路由到自定义 UDF（UDF 内部处理任意转义符），仅当转义符为反斜杠时保留原生 LIKE
//! （保持其既有行为，避免回归）。
//!
//! 触发条件：SQL 文本中出现 `<left> [NOT] [I]LIKE <pattern> ESCAPE '<ch>'`。`left` / `pattern`
//! 可为字面量或简单表达式（惰性匹配到首个 ` LIKE` / `ESCAPE` 关键字）。

use std::sync::OnceLock;

use regex::Regex;

fn rewrite_like_escape_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // 左操作数与模式：单引号串 / 简单标识符 / 括号表达式（可经 || 连接）。
        // 这样不会把前导 `SELECT ` 等关键字吞进 left（避免误改写整句）。
        // 捕获：left / NOT? / (I?)LIKE / pattern / escape-char（单字符）
        let token = r"(?:'[^']*'|\([^)]*\)|[A-Za-z_][A-Za-z0-9_.]*)";
        let operand = format!(r"(?:{tok}(?:\s*\|\|\s*{tok})*)", tok = token);
        let pat = format!(
            r"(?is)({op})\s+(NOT\s+)?(I?LIKE)\s+({op})\s+ESCAPE\s+'([^'])'",
            op = operand
        );
        Regex::new(&pat).expect("rewrite_like_escape pattern compiles")
    })
}

/// `X [NOT] [I]LIKE Y ESCAPE 'z'` → `pks_like(X, Y, 'z')` / `NOT pks_ilike(X, Y, 'z')` 等。
pub fn rewrite_like_escape(sql: &str) -> String {
    let re = rewrite_like_escape_re();
    re.replace_all(sql, |caps: &regex::Captures| {
        let original = caps.get(0).unwrap().as_str();
        let left = &caps[1];
        let not_kw = caps.get(2).map(|m| m.as_str()).unwrap_or("");
        let kind = &caps[3]; // LIKE | ILIKE
        let pat = &caps[4];
        let esc = &caps[5];
        // 反斜杠转义走原生 LIKE（保持其既有行为，避免回归）
        if esc == "\\" {
            return original.to_string();
        }
        let func = if kind.eq_ignore_ascii_case("ILIKE") {
            "pks_ilike"
        } else {
            "pks_like"
        };
        let inner = format!("{}({}, {}, '{}')", func, left, pat, esc);
        if not_kw.is_empty() {
            inner
        } else {
            format!("NOT {}", inner)
        }
    })
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_like_escape() {
        assert_eq!(
            rewrite_like_escape("select 'hawkeye' LIKE 'h%' ESCAPE '#' AS t;"),
            "select pks_like('hawkeye', 'h%', '#') AS t;"
        );
        assert_eq!(
            rewrite_like_escape("SELECT 'indio' NOT LIKE '_ndio' ESCAPE '$' AS f;"),
            "SELECT NOT pks_like('indio', '_ndio', '$') AS f;"
        );
        assert_eq!(
            rewrite_like_escape("SELECT 'x' ILIKE 'X%' ESCAPE '#' AS t;"),
            "SELECT pks_ilike('x', 'X%', '#') AS t;"
        );
    }

    #[test]
    fn leaves_backslash_escape_untouched() {
        // 反斜杠转义保留原生 LIKE
        let sql = "select 'a\\_c' LIKE 'a\\_c' ESCAPE '\\' AS t;";
        assert_eq!(rewrite_like_escape(sql), sql);
    }
}
