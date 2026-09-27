use super::*;
/// 失效范围：数据写→涉及表；DDL→全部。
pub enum InvalidationScope {
    Tables(Vec<String>),
    All,
}

/// 判定写/DDL 的失效范围（直接消费 AST，避免重复解析）。读 SQL 返回 `None`。
pub fn write_invalidation_for_stmt(stmt: &Statement) -> Option<InvalidationScope> {
    match stmt {
        Statement::Insert(ins) => {
            let tables = match &ins.table {
                TableObject::TableName(name) => vec![leaf_name(name)],
                _ => vec![],
            };
            Some(InvalidationScope::Tables(tables))
        }
        Statement::Update(upd) => {
            let mut tables = Vec::new();
            collect_table(&upd.table.relation, &mut tables);
            Some(InvalidationScope::Tables(tables))
        }
        Statement::Delete(del) => {
            // 优先用 DELETE 显式声明的表名；否则从 FROM 子句取
            let mut tables: Vec<String> = del.tables.iter().map(leaf_name).collect();
            if tables.is_empty() {
                match &del.from {
                    FromTable::WithFromKeyword(twj) | FromTable::WithoutKeyword(twj) => {
                        for t in twj {
                            collect_table(&t.relation, &mut tables);
                        }
                    }
                }
            }
            Some(InvalidationScope::Tables(tables))
        }
        // DDL / TRUNCATE：schema 或全表变化 → 失效全部
        Statement::CreateTable(_)
        | Statement::AlterTable(_)
        | Statement::Drop { .. }
        | Statement::Truncate(_) => Some(InvalidationScope::All),
        // COPY（2026-09-14 write_header_default 实锤）：FROM 方向灌数据进表 →
        // 按表失效；TO 方向改写**外部文件**——执行缓存以 SQL 文本为键，感知不到
        // 文件内容变化（同文本 read_csv 查询在 COPY TO 重写文件后命中陈旧缓存，
        // line 36 mismatch 根因）→ 只能全失效。Query 形态 FROM（COPY (SELECT..)
        // FROM file INTO t）目标表不可静态判定，保守全失效。
        Statement::Copy { source, to, .. } => {
            if *to {
                Some(InvalidationScope::All)
            } else {
                match source {
                    CopySource::Table { table_name, .. } => {
                        Some(InvalidationScope::Tables(vec![leaf_name(table_name)]))
                    }
                    CopySource::Query(_) => Some(InvalidationScope::All),
                }
            }
        }
        _ => None, // 读
    }
}

/// 文本级 COPY 失效兜底（2026-09-14 write_header_default 实锤）。
///
/// DuckDB 方言选项（`DELIMITER '\t'` 等）sqlparser PksDialect 拒解析
///（"Expect a char"）→ `parse_sql` 失败 → stmt=None，AST 级
/// `write_invalidation_for_stmt` 盲区；而执行缓存以 SQL 文本为键——
/// COPY TO 改写外部文件后，同文本 `read_csv` 查询会命中陈旧缓存。
/// 本函数在 stmt 缺位时按文本形态给出失效范围：
/// - `COPY ... TO ...`（含 `COPY (SELECT..) TO`）：改写外部文件 → `All`
///   （缓存无法追溯文件依赖）
/// - `COPY <t> FROM ...`：灌数据进表 → `Tables([t])`，表名提取不出保守 `All`
/// - `COPY INTO <t> ...`（Snowflake）：→ `Tables([t])`
///
/// 词法：只取**括号深度 0** 的词（query 形态的内层 SELECT/FROM 不干扰方向
/// 判定）；单引号字面量整体跳过。仅当文本（trim 后）以 COPY 词开头才生效
/// ——合法语句中开头为 COPY 的只有 COPY 语句本身。
pub fn copy_scope_from_text(sql: &str) -> Option<InvalidationScope> {
    let head = sql.trim_start();
    if head.len() < 4 || !head[..4].eq_ignore_ascii_case("COPY") {
        return None;
    }
    if head.as_bytes().get(4).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
        return None; // COPYRIGHT 之类更长标识符开头，非 COPY 语句
    }
    // 深度 0 词序列
    let b = head.as_bytes();
    let mut tokens: Vec<String> = Vec::new();
    let mut i = 4usize;
    let mut depth = 0i32;
    let mut in_sq = false;
    while i < b.len() {
        let c = b[i];
        if in_sq {
            if c == b'\'' {
                in_sq = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' => in_sq = true,
            b'(' => depth += 1,
            b')' => depth -= 1,
            b';' if depth == 0 => break,
            c if depth == 0
                && (c.is_ascii_alphanumeric() || c == b'_' || c == b'"' || c == b'.') =>
            {
                let start = i;
                i += 1;
                while i < b.len()
                    && (b[i].is_ascii_alphanumeric()
                        || b[i] == b'_'
                        || b[i] == b'"'
                        || b[i] == b'.')
                {
                    i += 1;
                }
                tokens.push(head[start..i].to_ascii_uppercase());
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    let Some(first) = tokens.first() else {
        return None;
    };
    if first == "INTO" {
        // Snowflake COPY INTO <t> FROM ...
        return Some(match tokens.get(1).and_then(|t| leaf_of_token(t)) {
            Some(t) => InvalidationScope::Tables(vec![t]),
            None => InvalidationScope::All,
        });
    }
    if first == "TO" {
        // query 形态 COPY (SELECT..) TO 'f'：深度 0 首词即方向
        return Some(InvalidationScope::All);
    }
    let dir = tokens
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, t)| t.as_str() == "TO" || t.as_str() == "FROM")
        .map(|(_, t)| t.as_str());
    match dir {
        Some("TO") => Some(InvalidationScope::All),
        Some("FROM") => Some(match leaf_of_token(first) {
            Some(t) => InvalidationScope::Tables(vec![t]),
            None => InvalidationScope::All,
        }),
        _ => None,
    }
}

/// COPY 兜底词 → 表叶名（剥双引号与 schema 前缀，小写；空则 None）。
fn leaf_of_token(token: &str) -> Option<String> {
    let leaf = token
        .trim_matches('"')
        .rsplit('.')
        .next()?
        .to_ascii_lowercase();
    if leaf.is_empty() {
        None
    } else {
        Some(leaf)
    }
}
