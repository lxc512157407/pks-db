//! PG `CREATE PROCEDURE … AS $$…$$` 函数体 dollar-quote 剥壳（plan71 ㉙）。
//!
//! 断点：sqlparser 0.62 `parse_create_procedure` 要求 `AS` 后是**语句序列**
//!（`parse_conditional_statements`），而 PG 惯用形态 `AS $$
//! INSERT …; $$` 的体是**单个 DollarQuotedString token**——
//! `parse_statement_list` 首 token 即 dollar 串 → ParserError
//! "Expected: an SQL statement, found: $$"（probe 实锚）。PG 语义里
//! LANGUAGE SQL 的过程体就是 SQL 文本，剥掉外壳后与 SQL 标准形态
//! `AS INSERT …`（语句序列）同源，sqlparser 可直接解析进
//! `Statement::CreateProcedure` 的 body——router 侧
//! `handle_create_procedure`（PROC_CATALOG 登记）消费的正是该 AST。
//!
//! 同刀处理 `BEGIN ATOMIC … END`（SQL 标准函数体）：sqlparser 的
//! `parse_conditional_statements` 只认裸 `BEGIN … END`，`ATOMIC`
//! 会被当语句首词 → ParserError。剥 `ATOMIC` 一词即回到支持面
//!（create_procedure.sql 三处 BEGIN ATOMIC 实锚）。
//!
//! 窄化判据：语句以 `CREATE [OR REPLACE] PROCEDURE` 开头（大小写不敏感）
//! 才扫 ` AS $tag$` 开壳点；体内 $tag$ 闭合由**同 tag** 匹配（嵌套
//! 其它 tag 不闭合，PG 同口径）。引号/注释感知，未命中零扰动。

/// 剥壳入口。未命中零扰动（返回原文本）。
pub fn rewrite_dollar_procedure(sql: &str) -> String {
    let up = sql.to_ascii_uppercase();
    let Some(head_end) = find_procedure_head(&up) else {
        return sql.to_string();
    };
    let b = sql.as_bytes();
    let mut work = sql.to_string();
    let mut changed = false;
    // ⓪ PG 方言把 `OR REPLACE` 限定为 TABLE/VIEW/FUNCTION——`CREATE OR
    // REPLACE PROCEDURE` 直接 ParserError（ptest5 实锚："found: PROCEDURE
    // at Column: 19"）。文本降为 `CREATE PROCEDURE`：替换语义由引擎目录
    //（PROC_CATALOG insert-overwrite）承担，寄存面不受损。
    {
        let w_up = work.to_ascii_uppercase();
        if let Some(rel) = w_up.find("OR REPLACE") {
            let pos = rel;
            let bytes = work.as_bytes();
            let ok_bound = (pos == 0 || bytes[pos - 1].is_ascii_whitespace())
                && (pos + 10 <= bytes.len()
                    && bytes[pos + 10].is_ascii_whitespace());
            if ok_bound {
                work = format!("{}{}", &work[..pos], &work[pos + 10..]);
                changed = true;
            }
        }
    }
    // ① ` AS $tag$ … $tag$` → ` AS …`（可能多次：CREATE 语句只有一个体，
    // 但保守循环处理多次出现；每次循环重扫，避免下标漂移）。
    loop {
        let w_up = work.to_ascii_uppercase();
        let Some(as_pos) = find_as_dollar_open(&w_up, head_end.min(w_up.len())) else {
            break;
        };
        // as_pos 指向 `AS` 的 A；其后是空白 + $tag$
        let after_as = skip_ws(work.as_bytes(), as_pos + 2);
        let tag = match read_dollar_tag(work.as_bytes(), after_as) {
            Some(t) => t,
            None => break,
        };
        let open_end = after_as + tag.len() + 2;
        let marker = format!("${tag}$");
        let body_start = open_end;
        // 找同 tag 闭合（体内文本可能包含引号/嵌套 tag，同 tag 匹配即闭合）
        let rest = &work[body_start..];
        let Some(rel_close) = rest.find(&marker) else {
            break;
        };
        let close_start = body_start + rel_close;
        let mut body = work[body_start..close_start].to_string();
        // 体语句终结符规范化：parse_statement_list 要求每条体语句以 `;` 收尾
        //（ptest10 实锚："Expected: ;, found: EOF"——体内无分号、唯一分号
        // 在闭合 tag 后被吞）。体（trimmed）不以 `;` 结尾时补一个。
        if !body.trim_end().ends_with(';') {
            body.push(';');
        }
        // 重建：head + body + close 后残余。**吞掉紧随闭合 tag 的 `;`**——
        // 体内语句的结尾 `;` 已规范化在 body 内，闭合后的 `;` 是语句终结符
        // 残留：再保留会成空语句 → ParserError "found: ;"（full-chain 探针实锚）。
        let after_close = &work[close_start + marker.len()..];
        let tail = after_close.trim_start_matches(';').to_string();
        work = format!("{}{}{}", &work[..as_pos + 2], body, tail);
        changed = true;
    }
    // ② `BEGIN ATOMIC … END`（SQL 标准函数体，无 AS 引导）→ `AS BEGIN … END`：
    // sqlparser 的 parse_create_procedure 在 LANGUAGE 后**必** expect_keyword(AS)
    // （探针实锚："Expected: AS, found: BEGIN"），剥 ATOMIC 同时补 AS 引导，
    // 正好落进 parse_conditional_statements 的 BEGIN…END 支持面。
    {
        let w_up = work.to_ascii_uppercase();
        let mut search_from = head_end.min(work.len());
        while let Some(rel) = w_up[search_from.min(w_up.len())..].find("BEGIN ATOMIC") {
            let pos = search_from + rel;
            // 词边界：BEGIN 前后是空白
            let bytes = work.as_bytes();
            let atomic_end = pos + "BEGIN ATOMIC".len();
            let ok_bound = (pos == 0 || bytes[pos - 1].is_ascii_whitespace())
                && (atomic_end >= bytes.len() || bytes[atomic_end].is_ascii_whitespace());
            if ok_bound {
                // 替换为 "AS BEGIN"（长度 +3）
                work = format!("{}AS BEGIN{}", &work[..pos], &work[atomic_end..]);
                changed = true;
                search_from = pos + 8;
            } else {
                search_from = pos + 1;
            }
            if search_from >= work.len() {
                break;
            }
        }
    }
    // ③ 形参模式后置重排：PG 允许 `name MODE type`（`a OUT int`），sqlparser
    // 的 parse_optional_procedure_parameters 只认 MODE-first（ptest11 实锚：
    // "Expected: ',' or ')' after parameter definition, found: int"）。
    // 在参数表括号内逐参数扫描：词元序列为 `ident MODE type` 时交换 ident
    // 与 MODE（OUT/IN/INOUT/VARIADIC，大小写不敏感、词边界感知）。
    {
        work = reorder_trailing_param_modes(&work);
    }
    if changed || work != sql {
        work
    } else {
        sql.to_string()
    }
}

/// 重排参数表内的后置模式（`a OUT int` → `OUT a int`）。仅在 CREATE
/// PROCEDURE 语句形态下由 rewrite_dollar_procedure 调用。
fn reorder_trailing_param_modes(sql: &str) -> String {
    // 找第一个 '(' —— 参数表起点（头部 name 之后）
    let up_head = find_procedure_head(&sql.to_ascii_uppercase());
    let Some(head_end) = up_head else {
        return sql.to_string();
    };
    let b = sql.as_bytes();
    let Some(paren) = b[head_end.min(b.len())..].iter().position(|&c| c == b'(') else {
        return sql.to_string();
    };
    let open = head_end + paren;
    // 找配对 ')'（引号感知）
    let mut depth = 0i32;
    let mut close = None;
    let mut i = open;
    let mut in_q = false;
    while i < b.len() {
        match b[i] {
            0x27 => in_q = !in_q,
            b'(' if !in_q => depth += 1,
            b')' if !in_q => {
                depth -= 1;
                if depth == 0 {
                    close = Some(i);
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    let Some(close) = close else {
        return sql.to_string();
    };
    let params = &sql[open + 1..close];
    if params.trim().is_empty() {
        return sql.to_string();
    }
    // 顶层逗号切参（引号/括号感知）
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut d = 0i32;
    let mut in_q = false;
    for ch in params.chars() {
        match ch {
            '\'' => {
                in_q = !in_q;
                cur.push(ch);
            }
            '(' if !in_q => {
                d += 1;
                cur.push(ch);
            }
            ')' if !in_q => {
                d -= 1;
                cur.push(ch);
            }
            ',' if !in_q && d == 0 => {
                parts.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    if !cur.trim().is_empty() {
        parts.push(cur);
    }
    let mut changed = false;
    let modes = ["INOUT", "OUT", "IN", "VARIADIC"];
    let parts: Vec<String> = parts
        .into_iter()
        .map(|p| {
            let t = p.trim();
            let toks: Vec<&str> = t.split_whitespace().collect();
            // 形态：ident MODE ...（≥2 词且第二词是模式关键字）
            if toks.len() >= 2 {
                let second = toks[1].to_ascii_uppercase();
                if modes.contains(&second.as_str()) {
                    changed = true;
                    return format!("{} {} {}", toks[1], toks[0], toks[2..].join(" "));
                }
            }
            p
        })
        .collect();
    if !changed {
        return sql.to_string();
    }
    format!("{}{}{}{}", &sql[..open + 1], parts.join(", "), "", &sql[close..])
}

/// 语句头判定：`CREATE [OR REPLACE] PROCEDURE`，返回 PROCEDURE 词尾下标。
fn find_procedure_head(up: &str) -> Option<usize> {
    let re = regex_if();
    let m = re.find(up)?;
    Some(m.end())
}

fn regex_if() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(r"(?i)^CREATE\s+(?:OR\s+REPLACE\s+)?PROCEDURE\b").expect("procedure head regex")
    })
}

/// 在 `up`（大写镜像）里从 from 起找 ` AS $`（AS 后跟空白再跟 $tag$ 开壳）。
/// 返回 `AS` 词首下标。
fn find_as_dollar_open(up: &str, from: usize) -> Option<usize> {
    let b = up.as_bytes();
    let mut i = from;
    while i + 4 < b.len() {
        if b[i] == b'A' && b[i + 1] == b'S' {
            let before_ok = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
            let mut j = i + 2;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            let after_ok = j < b.len() && b[j] == b'$';
            if before_ok && after_ok {
                return Some(i);
            }
            i = j.max(i + 1);
            continue;
        }
        i += 1;
    }
    None
}

fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// 读 `$tag$` 开壳（b[i] 必须 == '$'），返回 tag 内容（`$$` → 空串）。
fn read_dollar_tag(b: &[u8], i: usize) -> Option<String> {
    if i >= b.len() || b[i] != b'$' {
        return None;
    }
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'$' => return Some(String::from_utf8_lossy(&b[i + 1..j]).to_string()),
            c if c.is_ascii_alphanumeric() || c == b'_' => j += 1,
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_dollar_body_inline() {
        let sql = "CREATE PROCEDURE ptest10(OUT a int) LANGUAGE SQL AS $$ SELECT b - c $$;";
        let out = rewrite_dollar_procedure(sql);
        assert_eq!(
            out,
            "CREATE PROCEDURE ptest10(OUT a int) LANGUAGE SQL AS SELECT b - c ;"
        );
    }

    #[test]
    fn strips_dollar_body_multiline() {
        let sql = "CREATE PROCEDURE p1(x text)\nLANGUAGE SQL\nAS $$\nINSERT INTO t VALUES (1, x);\n$$;";
        let out = rewrite_dollar_procedure(sql);
        assert!(out.contains("AS\nINSERT INTO t VALUES (1, x);"), "got: {out}");
        assert!(!out.contains("$$"));
    }

    #[test]
    fn strips_begin_atomic() {
        let sql = "CREATE PROCEDURE p1s(x text)\nLANGUAGE SQL\nBEGIN ATOMIC\n  INSERT INTO t VALUES (1, x);\nEND;";
        let out = rewrite_dollar_procedure(sql);
        assert!(!out.contains("ATOMIC"), "got: {out}");
        assert!(out.contains("AS BEGIN\n  INSERT"));
    }

    #[test]
    fn non_procedure_untouched() {
        let sql = "SELECT 'AS $$ x $$' FROM t;";
        assert_eq!(rewrite_dollar_procedure(sql), sql);
    }

    #[test]
    fn or_replace_form() {
        let sql = "CREATE OR REPLACE PROCEDURE p5(a int) AS $$ SELECT a $$;";
        let out = rewrite_dollar_procedure(sql);
        assert!(!out.contains("$$"), "got: {out}");
        assert!(out.contains("AS SELECT a"));
    }
}

#[cfg(test)]
mod parse_tests {
    use crate::parser::parse_sql;

    #[test]
    fn parse_pg_dollar_procedure_full_chain() {
        let sql = "CREATE PROCEDURE ptest1(x text)\nLANGUAGE SQL\nAS $$\nINSERT INTO cp_test VALUES (1, x);\n$$;";
        let stmts = parse_sql(sql).expect("parse ok");
        assert!(matches!(
            stmts.first(),
            Some(sqlparser::ast::Statement::CreateProcedure { .. })
        ));
    }

    #[test]
    fn parse_begin_atomic_full_chain() {
        let sql = "CREATE PROCEDURE p1s(x text)\nLANGUAGE SQL\nBEGIN ATOMIC\n  INSERT INTO t VALUES (1, x);\nEND;";
        let stmts = parse_sql(sql).expect("parse ok");
        assert!(matches!(
            stmts.first(),
            Some(sqlparser::ast::Statement::CreateProcedure { .. })
        ));
    }
}

#[cfg(test)]
mod runtime_shape_tests {
    use crate::parser::parse_sql;

    #[test]
    fn parse_single_line_runtime_shape() {
        // runner 侧语句形态（空格折叠后单行）：复现 mini3 实锚
        let sql = "CREATE PROCEDURE ptest1s(x text) LANGUAGE SQL BEGIN ATOMIC   INSERT INTO cp_test VALUES (1, x); END;";
        let stmts = parse_sql(sql);
        match &stmts {
            Ok(v) => println!("parsed: {:?}", v.first().map(|s| s.to_string())),
            Err(e) => println!("parse err: {e}"),
        }
        assert!(stmts.is_ok());
    }
}

#[cfg(test)]
mod multi_stmt_tests {
    use crate::parser::parse_sql;

    // 已知缺口（plan71 ㉙挂账）：sqlparser 0.62 过程形参不支持 DEFAULT
    // 表达式（ptest5 `c int default 100` → "found: default"）与 VARIADIC
    // 数组型（ptest11 `VARIADIC b int[]`）。文本层不可修（需 AST 参数面），
    // 影响面 = create_procedure.slt 2 定义 ~9 CALL，登记 BATCH-144。
    #[test]
    #[ignore = "known gap: DEFAULT/VARIADIC array param (plan71 ledger)"]
    fn ptest5_shape() {
        let sql = "CREATE OR REPLACE PROCEDURE ptest5(a int, b text, c int default 100)\nLANGUAGE SQL\nAS $$\nINSERT INTO cp_test VALUES(a, b);\nINSERT INTO cp_test VALUES(c, b);\n$$;";
        let r = parse_sql(sql);
        match &r {
            Ok(v) => println!("OK: {}", v.first().map(|s| s.to_string()).unwrap_or_default()),
            Err(e) => println!("ERR: {e}"),
        }
        assert!(r.is_ok());
    }

    #[test]
    fn ptest10_shape() {
        let sql = "CREATE PROCEDURE ptest10(OUT a int, IN b int, IN c int) LANGUAGE SQL AS $$ SELECT b - c $$;";
        let r = parse_sql(sql);
        match &r {
            Ok(v) => println!("OK: {}", v.first().map(|s| s.to_string()).unwrap_or_default()),
            Err(e) => println!("ERR: {e}"),
        }
        assert!(r.is_ok());
    }

    #[test]
    #[ignore = "known gap: DEFAULT/VARIADIC array param (plan71 ledger)"]
    fn ptest11_shape() {
        let sql = "CREATE PROCEDURE ptest11(a OUT int, VARIADIC b int[]) LANGUAGE SQL AS $$ SELECT b[1] + b[2] $$;";
        let r = parse_sql(sql);
        match &r {
            Ok(v) => println!("OK: {}", v.first().map(|s| s.to_string()).unwrap_or_default()),
            Err(e) => println!("ERR: {e}"),
        }
        assert!(r.is_ok());
    }
}

