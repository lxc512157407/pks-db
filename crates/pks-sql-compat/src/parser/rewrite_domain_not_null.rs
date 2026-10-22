//! `CREATE DOMAIN` 的 `NOT NULL` 约束折叠（plan65 S22 语料配套）。
//!
//! ## 背景
//! PG 域约束文法（sql-createdomain.html）：
//! ```text
//! domain_constraint := [ CONSTRAINT name ] { NOT NULL | NULL | CHECK (expr) }
//! ```
//! 但 sqlparser 0.62 的 `parse_create_domain` 用 `parse_optional_table_constraint`
//! 收约束——那是**表约束**解析器，只认 UNIQUE/PRIMARY/FOREIGN/CHECK/INDEX，
//! `NOT NULL` / `NULL` 是**列选项**而非表约束，无 AST 落点 →
//! `ParserError("Expected: end of statement, found: NOT")`（json.slt:988
//! `CREATE DOMAIN js_int_not_null AS int NOT NULL` 实锚；上游修复无时间表）。
//!
//! ## 方案（为什么不改引擎/不自带 parser）
//! 文本层把**语句级 CREATE DOMAIN 的 depth-0 `NOT NULL`** 折叠成
//! `CHECK (VALUE IS NOT NULL)`：
//! - `VALUE IS NOT NULL` 是合法 PG 域 CHECK 表达式，且 `IS NOT NULL` 永不
//!   返回 NULL（不像 `VALUE > 0` 对 NULL 求 UNKNOWN 而放行）——与 NOT NULL
//!   **语义严格等价**；
//! - 折叠后走既有域 CHECK 管线（`domains::extract_domain_constraints` →
//!   建表期 `substitute_value_placeholder` 替换 `VALUE` → 列名 →
//!   `EntityDef::checks` 写路径强制），零新增求值逻辑；
//! - router 侧 `extract_domain_constraints` 另识别该规范形回填
//!   `DomainDef::not_null`（列级 NOT NULL，PG 同口径），不重复落 CHECK。
//!
//! ## 窄化边界（未命中零扰动）
//! - 语句前缀必须是 `CREATE` + 空白/注释 + `DOMAIN`（大小写不敏感），
//!   且扫描起点跳过域名——`CREATE TABLE t (a int NOT NULL)`、
//!   `ALTER TABLE … SET NOT NULL` 等其余语句一律不碰；
//! - 只折 **paren 深度 0** 的 `NOT NULL`——CHECK `(VALUE IS NOT NULL)`、
//!   `DEFAULT (a IS NOT NULL)` 等括号内形态天然保护；
//! - 引号（单/双）、行注释、块注释、dollar-quote（`$$…$$`/`$tag$…$tag$`）
//!   全程跳过——`DEFAULT NULL`、`DEFAULT $$NOT NULL$$`、
//!   `SELECT 'CREATE DOMAIN x AS int NOT NULL'` 零扰动；
//! - 命名约束形态 `CONSTRAINT nn NOT NULL` 一并折叠为
//!   `CONSTRAINT nn CHECK (VALUE IS NOT NULL)`（前视扫描，无回溯）。
//!
//! 已知缺口（诚实挂账）：裸 `NULL` 约束（PG 默认行为，no-op）不剥除——
//! 与 `DEFAULT NULL` 的 depth-0 `NULL` 无法仅凭词面区分，宁可不折。

/// 把语句级 `CREATE DOMAIN` 的 depth-0 `NOT NULL` 折叠成
/// `CHECK (VALUE IS NOT NULL)`（命名约束形态保留约束名）。
/// 非 CREATE DOMAIN 语句 / 无 depth-0 NOT NULL → 原样返回。
pub fn rewrite_domain_not_null(sql: &str) -> String {
    // 快路径：无 DOMAIN / 无 NOT 词 → 零扰动（大多数语句走这里）。
    let upper = sql.to_ascii_uppercase();
    if !upper.contains("DOMAIN") || !upper.contains("NOT") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let n = b.len();
    // ① 前缀：CREATE + 空白/注释 + DOMAIN（词边界，大小写不敏感）。
    let start = skip_ws_comments(b, 0, n);
    let Some(i0) = match_word(b, start, n, b"CREATE") else {
        return sql.to_string();
    };
    let Some(j) = match_word(b, skip_ws_comments(b, i0, n), n, b"DOMAIN") else {
        return sql.to_string();
    };
    // ② 跳过域名（裸词或双引号标识符）——扫描起点之后才允许折 NOT NULL。
    let mut k = skip_ws_comments(b, j, n);
    if k < n && b[k] == b'"' {
        k = skip_quoted(b, k, n, b'"');
    } else {
        while k < n && !(b[k] as char).is_whitespace() && b[k] != b'(' && b[k] != b';' {
            k += 1;
        }
    }
    // ③ 主扫描：depth-0 找 `NOT NULL` / `CONSTRAINT <ident> NOT NULL`。
    // 拷贝纪律：每个字符恰好进 out 一次（前缀段拷贝 / 段拷贝 / 折叠替换 /
    // 逐字），不维护 second cursor——首版双游标 + continue 吞括号字符
    // 双推实锤；二版忘种前缀（out 从扫描起点起丢 CREATE DOMAIN 词）实锤。
    let mut out = String::with_capacity(sql.len() + 32);
    out.push_str(&sql[..k]); // 前缀 CREATE … DOMAIN <name> 原样保留
    let mut depth = 0usize;
    let mut folded = false;
    let mut i = k;
    while i < n {
        // 引号 / 注释 / dollar-quote 原样拷贝（内容不参与词匹配）。
        if let Some(end) = skip_special(b, i, n) {
            out.push_str(&sql[i..end]);
            i = end;
            continue;
        }
        if b[i] == b'(' {
            depth += 1;
            out.push('(');
            i += 1;
            continue;
        }
        if b[i] == b')' {
            depth = depth.saturating_sub(1);
            out.push(')');
            i += 1;
            continue;
        }
        if depth == 0 {
            // 命名约束前视：CONSTRAINT <ident> NOT NULL → 整段折叠。
            if let Some(after_kw) = match_word(b, i, n, b"CONSTRAINT") {
                let mut p = skip_ws_comments(b, after_kw, n);
                let ident_start = p;
                if p < n && b[p] == b'"' {
                    p = skip_quoted(b, p, n, b'"');
                } else {
                    while p < n && is_ident_byte(b[p]) {
                        p += 1;
                    }
                }
                let ident = &sql[ident_start..p];
                if !ident.is_empty() {
                    let q = skip_ws_comments(b, p, n);
                    if let Some(after_not) = match_word(b, q, n, b"NOT") {
                        let r = skip_ws_comments(b, after_not, n);
                        if let Some(after_null) = match_word(b, r, n, b"NULL") {
                            out.push_str("CONSTRAINT ");
                            out.push_str(ident);
                            out.push_str(" CHECK (VALUE IS NOT NULL)");
                            i = after_null;
                            folded = true;
                            continue;
                        }
                    }
                }
            }
            // 裸 NOT NULL → CHECK (VALUE IS NOT NULL)。
            if let Some(after_not) = match_word(b, i, n, b"NOT") {
                let r = skip_ws_comments(b, after_not, n);
                if let Some(after_null) = match_word(b, r, n, b"NULL") {
                    out.push_str("CHECK (VALUE IS NOT NULL)");
                    i = after_null;
                    folded = true;
                    continue;
                }
            }
        }
        let ch = sql[i..].chars().next().unwrap_or('\0');
        out.push(ch);
        i += ch.len_utf8();
    }
    if !folded {
        return sql.to_string();
    }
    out
}

/// 词匹配（大小写不敏感 + 词边界）：命中返回词尾下标。
fn match_word(b: &[u8], i: usize, n: usize, w: &[u8]) -> Option<usize> {
    if i + w.len() > n || !b[i..i + w.len()].eq_ignore_ascii_case(w) {
        return None;
    }
    let left_ok = i == 0 || !is_ident_byte(b[i - 1]);
    let right = i + w.len();
    let right_ok = right >= n || !is_ident_byte(b[right]);
    if left_ok && right_ok {
        Some(right)
    } else {
        None
    }
}

fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80
}

/// 跳过空白 + 行注释（`--` 至行尾）+ 块注释（`/* */`）。
fn skip_ws_comments(b: &[u8], mut i: usize, n: usize) -> usize {
    loop {
        while i < n && (b[i] as char).is_whitespace() {
            i += 1;
        }
        if i + 1 < n && b[i] == b'-' && b[i + 1] == b'-' {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < n && b[i] == b'/' && b[i + 1] == b'*' {
            i += 2;
            while i + 1 < n && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }
        return i;
    }
}

/// 跳过引号串（`''`/`""` 转义感知），返回闭引号之后的下标。
fn skip_quoted(b: &[u8], i: usize, n: usize, q: u8) -> usize {
    let mut j = i + 1;
    while j < n {
        if b[j] == q {
            if j + 1 < n && b[j + 1] == q {
                j += 2;
                continue;
            }
            return j + 1;
        }
        j += 1;
    }
    n
}

/// 跳过引号串 / 行注释 / 块注释 / dollar-quote（`$tag$…$tag$`）。
/// 命中返回段尾下标；都不是返回 None。
fn skip_special(b: &[u8], i: usize, n: usize) -> Option<usize> {
    match b[i] {
        b'\'' => Some(skip_quoted(b, i, n, b'\'')),
        b'"' => Some(skip_quoted(b, i, n, b'"')),
        b'-' if i + 1 < n && b[i + 1] == b'-' => {
            let mut j = i;
            while j < n && b[j] != b'\n' {
                j += 1;
            }
            Some(j)
        }
        b'/' if i + 1 < n && b[i + 1] == b'*' => {
            let mut j = i + 2;
            while j + 1 < n && !(b[j] == b'*' && b[j + 1] == b'/') {
                j += 1;
            }
            Some((j + 2).min(n))
        }
        b'$' => skip_dollar_quote(b, i, n),
        _ => None,
    }
}

/// dollar-quote：`$tag$ … $tag$`（tag 为空或标识符）。开闭 tag 必须一致；
/// 未闭合吞到语句尾（宁保守——不匹配词即可）。
fn skip_dollar_quote(b: &[u8], i: usize, n: usize) -> Option<usize> {
    let mut j = i + 1;
    while j < n && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
        j += 1;
    }
    if j >= n || b[j] != b'$' {
        return None; // 不是 dollar-quote opener（如 `$1` 占位符）
    }
    let tag_len = j + 1 - i; // opener 长度（含两个 $）
    let mut k = j + 1;
    while k + tag_len <= n {
        if b[k] == b'$' && b[i..i + tag_len] == b[k..k + tag_len] {
            return Some(k + tag_len);
        }
        k += 1;
    }
    Some(n)
}

#[cfg(test)]
mod tests {
    use super::rewrite_domain_not_null;

    #[test]
    fn domain_not_null_folds_to_check() {
        let out = rewrite_domain_not_null("CREATE DOMAIN js_int_not_null AS int NOT NULL");
        assert_eq!(
            out,
            "CREATE DOMAIN js_int_not_null AS int CHECK (VALUE IS NOT NULL)"
        );
    }

    #[test]
    fn domain_not_null_case_insensitive_and_ws() {
        let out = rewrite_domain_not_null("  create   domain\nd as int\t not\nnull ;");
        assert_eq!(
            out,
            "  create   domain\nd as int\t CHECK (VALUE IS NOT NULL) ;"
        );
    }

    #[test]
    fn domain_named_constraint_not_null_keeps_name() {
        let out = rewrite_domain_not_null("CREATE DOMAIN d AS int CONSTRAINT nn NOT NULL");
        assert_eq!(
            out,
            "CREATE DOMAIN d AS int CONSTRAINT nn CHECK (VALUE IS NOT NULL)"
        );
    }

    #[test]
    fn domain_check_paren_not_null_untouched() {
        // 用户显式写的 CHECK (VALUE IS NOT NULL)——括号内，零扰动。
        let sql = "CREATE DOMAIN d AS int CHECK (VALUE IS NOT NULL)";
        assert_eq!(rewrite_domain_not_null(sql), sql);
    }

    #[test]
    fn domain_default_null_untouched() {
        // depth-0 的 DEFAULT NULL 不得被当成域 NULL 约束剥掉。
        let sql = "CREATE DOMAIN d AS int DEFAULT NULL";
        assert_eq!(rewrite_domain_not_null(sql), sql);
    }

    #[test]
    fn domain_default_dollar_quote_untouched() {
        let sql = "CREATE DOMAIN d AS text DEFAULT $$NOT NULL$$";
        assert_eq!(rewrite_domain_not_null(sql), sql);
    }

    #[test]
    fn domain_after_check_constraint() {
        let out =
            rewrite_domain_not_null("CREATE DOMAIN d AS int CHECK (VALUE > 0) NOT NULL");
        assert_eq!(
            out,
            "CREATE DOMAIN d AS int CHECK (VALUE > 0) CHECK (VALUE IS NOT NULL)"
        );
    }

    #[test]
    fn non_domain_statements_untouched() {
        for sql in [
            "CREATE TABLE t (a int NOT NULL)",
            "ALTER TABLE t ALTER COLUMN a SET NOT NULL",
            "SELECT 'CREATE DOMAIN x AS int NOT NULL'",
            "INSERT INTO t (a) VALUES ('NOT NULL')",
            "CREATE DOMAINISH d AS int NOT NULL",
        ] {
            assert_eq!(rewrite_domain_not_null(sql), sql, "must not touch: {sql}");
        }
    }

    #[test]
    fn quoted_domain_name_with_not_null_words() {
        // 域名本体含 NOT/NULL 词（引号内）——不得误折。
        let sql = "CREATE DOMAIN \"not null\" AS int";
        assert_eq!(rewrite_domain_not_null(sql), sql);
    }

    #[test]
    fn folded_sql_parses_and_keeps_check() {
        // 端到端：折叠产物必须过 parse_sql，且 AST 里 CHECK 形态正确。
        let stmts =
            crate::parser::parse_sql("CREATE DOMAIN js_int_not_null AS int NOT NULL")
                .expect("folded sql must parse");
        let rendered = stmts[0].to_string();
        assert!(
            rendered.to_ascii_uppercase().contains("CHECK (VALUE IS NOT NULL)"),
            "got: {rendered}"
        );
    }
}
