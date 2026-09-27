//! 分区违规/strip/order_by 改写（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::parse_sql::parse_sql;

/// MySQL 分区 DDL 语义校验（BATCH-20，2026-09-21）。
///
/// 语料 pinned（mysql-mtr partition_column.slt 26 条 statement error 块）：
/// MySQL 对 `PARTITION BY RANGE|LIST COLUMNS (keys)` 的建表拒绝三类违规。
/// PKS 分区语义降级单表后这些 CREATE 意外成功 → `statement error` 块的期望
/// 错误未 raise（expected_error_not_raised）+ 表残留 → 后续 CREATE 撞 already
/// exists（两簇合计 118 条）。在 parse_sql 入口做词法级校验，违规 → Err
/// （解析失败 → DF 兜底同样拒收分区语法 → 语句层报错 = pinned 行为，且不建表）。
///
/// 三类违规：
/// 1. **禁型分区键**：RANGE/LIST COLUMNS 键列类型为 FLOAT/DOUBLE/DECIMAL/
///    TEXT 族/BLOB 族/BIT/ENUM/SET/TIME（MySQL 8 规则 + 语料实证 9 例）。
///    TIMESTAMP/DATETIME 在语料里是**允许**的（partition_column 成功案例），
///    故不在禁表。
/// 2. **重复分区键**：键列清单含重复列名（`COLUMNS(a,a)`，语料 4 例）。
/// 3. **MAXVALUE 非末位**：`VALUES LESS THAN (maxvalue, 10)` —— MAXVALUE 只能
///    做分区定义列表的末位值（语料 8 例）。
///
/// 只对 CREATE TABLE + `RANGE|LIST COLUMNS` 形态生效；普通 RANGE/LIST
/// （无 COLUMNS）与 KEY/HASH 分区不校验（语料无 pinned 禁例，保守不动）。
/// 门：仅 CREATE TABLE（get(..12) 防非 ASCII 短串 char 边界 panic；
/// 12 = "CREATE TABLE" 字节数）
pub fn mysql_partition_violation(sql: &str) -> Option<String> {
    let head = sql.trim_start();
    // 门：仅 CREATE TABLE（get(..12) 防非 ASCII 短串 char 边界 panic；
    // 12 = "CREATE TABLE" 字节数）
    match head.get(..12) {
        Some(h) if h.eq_ignore_ascii_case("CREATE TABLE") => {}
        _ => return None,
    }
    let upper = head.to_ascii_uppercase();
    // 定位 PARTITION BY RANGE|LIST COLUMNS
    let pb_idx = upper.find("PARTITION BY")?;
    let after = &upper[pb_idx + 12..];
    let after_trim = after.trim_start();
    // ③a 空/残缺 PARTITION BY：关键字后没有任何分区类型（直接分号或语句尾）
    // ——语料 190 行 `partition by;`
    if after_trim.is_empty() || after_trim.starts_with(';') {
        return Some("empty PARTITION BY clause".into());
    }
    let is_columns = after_trim.starts_with("RANGE COLUMNS") || after_trim.starts_with("LIST COLUMNS");
    if !is_columns {
        return None;
    }
    // 键列清单：COLUMNS 关键字后第一个 (...) ——括号深度感知
    let rest = &sql[pb_idx + 12..];
    let kw_end = rest
        .find(|c: char| c == '(')
        .map(|i| pb_idx + 12 + i)?;
    let keys_close = matching_paren(sql, kw_end)?;
    let keys_src = &sql[kw_end + 1..keys_close];
    let keys: Vec<String> = keys_src
        .split(',')
        .map(|k| k.trim().trim_matches('`').to_ascii_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    if keys.is_empty() {
        return None;
    }
    // ② 重复键
    let mut seen = std::collections::HashSet::new();
    for k in &keys {
        if !seen.insert(k.clone()) {
            return Some(format!("duplicate partition key column '{k}'"));
        }
    }
    // ① 禁型：从列定义括号取键列类型
    let cols_open = head.find('(')?;
    let cols_close = matching_paren(sql, cols_open)?;
    let cols_src = &sql[cols_open + 1..cols_close];
    for key in &keys {
        // 列定义形态：name TYPE [修饰...]（顶层逗号分隔，括号深度感知）
        for def in split_top_level_commas(cols_src) {
            let mut it = def.split_whitespace();
            let col_name = it.next()?.trim_matches('`').to_ascii_lowercase();
            if col_name != *key {
                continue;
            }
            let type_word = it.next()?.to_ascii_uppercase();
            let type_word = type_word.trim_end_matches('(');
            let base = type_word.split('(').next().unwrap_or(&type_word);
            const FORBIDDEN: &[&str] = &[
                "FLOAT", "DOUBLE", "DECIMAL", "NUMERIC", "TEXT", "TINYTEXT", "MEDIUMTEXT",
                "LONGTEXT", "BLOB", "TINYBLOB", "MEDIUMBLOB", "LONGBLOB", "BIT", "ENUM",
                "SET", "TIME", "JSON", "GEOMETRY",
                // 注意：TIMESTAMP/DATETIME/DATE **不禁**——MySQL 8.0 允许日期时间
                // 族作 RANGE/LIST COLUMNS 键，语料 partition_pruning.slt:2356 有
                // 合法 DATETIME 键 ok 块用例。BATCH-20 首版曾加禁（partition_column
                // error 块 TIMESTAMP 案例），但那是 MySQL 5.x  pinned 行为，误伤
                // 合法面（-3 ok 级联），撤除。5.x pinned 的 TIMESTAMP 案例转挂账。
            ];
            if FORBIDDEN.contains(&base) {
                return Some(format!(
                    "partition key column '{key}' has type {base} not allowed as partition field"
                ));
            }
            break;
        }
    }
    // ③ 分区定义区规则：键清单括号之后
    let defs_src = &sql[keys_close + 1..];
    let up_defs = defs_src.to_ascii_uppercase();
    for marker in ["VALUES LESS THAN (", "VALUES IN ("] {
        let mut search_from = 0usize;
        while let Some(rel) = up_defs[search_from..].find(marker) {
            let abs = search_from + rel;
            let open = abs + marker.len() - 1;
            if let Some(close) = matching_paren(defs_src, open) {
                let vals = split_top_level_commas(&defs_src[open + 1..close]);
                let is_less_than = marker.starts_with("VALUES LESS THAN");
                // ③b NULL 值：仅 VALUES LESS THAN 元组禁 NULL（MySQL 语义——RANGE
                // 边界不能是 NULL；LIST 的 VALUES IN 允许 NULL，语料 217/238/313
                // 行 ok 块实证 `values in (1, 3, 5, 7, 9, NULL)` 合法）。
                // BATCH-20 首版把 IN 也拒了 → 3 个文件建表失败级联（Δok -12）
                if is_less_than {
                    let contains_null = |v: &str| -> bool {
                        let t = v.trim();
                        t.eq_ignore_ascii_case("null")
                    };
                    if vals.iter().any(|v| contains_null(v)) {
                        return Some("NULL value not allowed in VALUES LESS THAN".into());
                    }
                }
                // ③c MAXVALUE 非末位（LESS THAN 元组内）——规则：同一元组内
                // MAXVALUE 之后跟非 MAXVALUE 才算违禁（`(maxvalue, maxvalue)`
                // 合法——MySQL 允许末位分区全 maxvalue）
                if is_less_than {
                    let mut seen_maxvalue = false;
                    for (idx, v) in vals.iter().enumerate() {
                        let is_max = v.trim().eq_ignore_ascii_case("maxvalue");
                        if seen_maxvalue && !is_max {
                            return Some(format!(
                                "MAXVALUE must be the last value in partition definition (position {}/{})",
                                idx + 1,
                                vals.len()
                            ));
                        }
                        if is_max {
                            seen_maxvalue = true;
                        }
                    }
                    // ③d LESS THAN 元组值数必须与键数一致（语料 484 `(10)` vs 2 键）
                    if vals.len() != keys.len() {
                        return Some(format!(
                            "VALUES LESS THAN has {} values but partition has {} key column(s)",
                            vals.len(),
                            keys.len()
                        ));
                    }
                } else {
                    // ③e MAXVALUE 不得出现在 VALUES IN 列表（语料 442/445 行）——
                    // 元素可能是元组 `(maxvalue, maxvalue)`，展层判
                    let contains_maxvalue = |v: &str| -> bool {
                        let t = v.trim();
                        if t.eq_ignore_ascii_case("maxvalue") {
                            return true;
                        }
                        if let Some(op) = t.find('(') {
                            if let Some(cl) = matching_paren(t, op) {
                                return split_top_level_commas(&t[op + 1..cl])
                                    .iter()
                                    .any(|x| x.trim().eq_ignore_ascii_case("maxvalue"));
                            }
                        }
                        false
                    };
                    if vals.iter().any(|v| contains_maxvalue(v)) {
                        return Some("MAXVALUE not allowed in VALUES IN list".into());
                    }
                    // ③f 多键分区 VALUES IN 的每个元素必须是括号元组且值数=键数
                    // （单键分区元素是裸标量，合法；语料 280/310 行）
                    if keys.len() > 1 {
                        for v in &vals {
                            let v = v.trim();
                            if !v.starts_with('(') {
                                return Some(format!(
                                    "VALUES IN element must be a parenthesized tuple for {}-column partition key: {v}",
                                    keys.len()
                                ));
                            }
                            if let Some(op) = v.find('(') {
                                if let Some(cl) = matching_paren(v, op) {
                                    let inner = split_top_level_commas(&v[op + 1..cl]);
                                    if inner.len() != keys.len() {
                                        return Some(format!(
                                            "VALUES IN tuple has {} values but partition has {} key column(s)",
                                            inner.len(),
                                            keys.len()
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            search_from = abs + marker.len();
        }
    }
    None
}

/// 括号配对：给定开括号下标，返回对应闭括号下标（字符串字面量感知）。
pub(crate) fn matching_paren(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if bytes.get(open) != Some(&b'(') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut i = open;
    while i < bytes.len() {
        let c = bytes[i];
        if in_sq {
            if c == b'\'' {
                in_sq = false;
            }
        } else if in_dq {
            if c == b'"' {
                in_dq = false;
            }
        } else {
            match c {
                b'\'' => in_sq = true,
                b'"' => in_dq = true,
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// 顶层逗号切分（括号深度感知，字符串字面量感知）。
pub(crate) fn split_top_level_commas(s: &str) -> Vec<String> {
    let bytes = s.as_bytes();
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let c = bytes[i];
        if in_sq {
            if c == b'\'' {
                in_sq = false;
            }
        } else if in_dq {
            if c == b'"' {
                in_dq = false;
            }
        } else {
            match c {
                b'\'' => in_sq = true,
                b'"' => in_dq = true,
                b'(' => depth += 1,
                b')' => depth -= 1,
                b',' if depth == 0 => {
                    parts.push(s[start..i].to_string());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    }
    parts.push(s[start..].to_string());
    parts
}

/// CREATE TABLE 分区子句剥离（plan55 外部语料兼容，2026-09-21）。
///
/// 语义：找到**顶层**（括号深度 0）的 `PARTITION BY` 关键字，截断到语句尾。
/// 括号深度感知保证只剥表级分区子句——列定义括号内的 `partition` 字样
/// （列名/字符串值）不会被误剥。仅对 CREATE TABLE 语句生效。
pub(crate) fn strip_partition_clause(sql: &str) -> Option<String> {
    let head = sql.trim_start();
    if !head.to_ascii_uppercase().starts_with("CREATE TABLE") {
        return None;
    }
    // 顶层扫描：遇 ( 深、遇 ) 浅；深度 0 处命中 PARTITION BY 词组即截断
    let bytes = sql.as_bytes();
    let mut depth: i32 = 0;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0 && i + 12 <= bytes.len() => {
                // 字节级比较（避免非 ASCII 多字节字符上 char 切片越界）
                if bytes[i..i + 12].eq_ignore_ascii_case(b"PARTITION BY")
                    && (i == 0
                        || !bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_')
                {
                    let mut out = sql[..i].trim_end().to_string();
                    if sql[sql.len() - 1..].starts_with(';') {
                        out.push(';');
                    }
                    return Some(out);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// DuckDB `ORDER BY ALL` → 逐列序号（2026-09-13，全库 sweep `No field named all`
/// 185 条根因）。DuckDB 语义 = 按 SELECT 输出列从左到右全部排序（方向/NULLS 修饰
/// 作用于每一列）；DF 55 无此扩展，`ALL` 被解析成列引用报 Schema error。
///
/// 实现：PksDialect 开 `supports_order_by_all` → parse 得 `OrderByKind::All` AST
/// → 改写为 `ORDER BY 1, 2, ..., n`（继承 OrderByOptions）。SELECT * / EXCLUDE
/// 列数未知 → 保守跳过（DF 报错挂台账）。仅顶层 Query（子查询内罕见，保守）。
pub(crate) fn rewrite_order_by_all_in_stmts(stmts: &mut [Statement]) {
    for stmt in stmts {
        if let Statement::Query(q) = stmt {
            rewrite_order_by_all_query(q);
        }
    }
}

/// 对单条 Query 做 ORDER BY ALL 改写，返回是否改写发生。
fn rewrite_order_by_all_query(q: &mut sqlparser::ast::Query) -> bool {
    use sqlparser::ast::{Expr, OrderByExpr, OrderByKind, SelectItem, SetExpr, Value, ValueWithSpan};
    // 列数：从 projection 数。Wildcard/EXCLUDE 列数未知 → 放弃（保守）。
    fn projection_count(body: &SetExpr) -> Option<usize> {
        match body {
            SetExpr::Select(s) => {
                let mut n = 0usize;
                for item in &s.projection {
                    match item {
                        SelectItem::UnnamedExpr(_)
                        | SelectItem::ExprWithAlias { .. }
                        | SelectItem::ExprWithAliases { .. } => n += 1,
                        SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _) => {
                            return None;
                        }
                    }
                }
                Some(n)
            }
            SetExpr::Query(inner) => projection_count(&inner.body),
            SetExpr::SetOperation { left, .. } => projection_count(left),
            _ => None,
        }
    }
    let Some(order_by) = q.order_by.as_mut() else {
        return false;
    };
    let OrderByKind::All(opts) = &order_by.kind else {
        return false;
    };
    let Some(n) = projection_count(&q.body) else {
        return false;
    };
    let opts = opts.clone();
    let exprs: Vec<OrderByExpr> = (1..=n as u64)
        .map(|i| OrderByExpr {
            expr: Expr::Value(ValueWithSpan {
                value: Value::Number(i.to_string(), false),
                span: sqlparser::tokenizer::Span::empty(),
            }),
            options: opts.clone(),
            with_fill: None,
        })
        .collect();
    order_by.kind = OrderByKind::Expressions(exprs);
    true
}

/// 文本级入口：含 `ORDER BY ALL` 的 SQL → parse + AST 改写 + Display 渲染回文本
/// （供 DF 路径消费；改写未发生时原样返回零扰动）。快路径：不含该 token 直接返回。
/// 文本级入口：含 `ORDER BY ALL` 的 SQL → parse（内嵌 AST 改写）+ Display 渲染
/// 回文本（供 DF 路径消费）。快路径：不含该 token 直接返回。
/// 改写未发生（Wildcard 投影列数未知等保守场景）时 AST 仍含 All，渲染输出
/// `ORDER BY ALL` 原样——返回原文保持零扰动（DF 报错挂台账）。
pub fn rewrite_order_by_all(sql: &str) -> String {
    if !sql.to_ascii_uppercase().contains("ORDER BY ALL") {
        return sql.to_string();
    }
    // 注意：parse_sql 已内嵌 rewrite_order_by_all_in_stmts（见其文档）——此处
    // 拿到的 stmts 已是改写后的 Expressions 形态，仅 Display 渲染回文本。
    let Ok(stmts) = parse_sql(sql) else {
        return sql.to_string();
    };
    let rendered = stmts
        .iter()
        .map(|s| s.to_string())
        .collect::<Vec<_>>()
        .join(";\n");
    if rendered.to_ascii_uppercase().contains("ORDER BY ALL") {
        // 改写未发生（保守跳过）：返回原文，避免 Display 规范化扰动
        return sql.to_string();
    }
    rendered
}
