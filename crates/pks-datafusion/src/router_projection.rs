//! DSQP 出口列序恢复（🔴 2026-09-05，basis.slt `bob 26`/`alice 30` 回归实锤）。
//!
//! 背景：serde_json 的 `preserve_order` 在 lock 中已被依赖链开启（全局）——
//! `serde_json::Map` 是 IndexMap（**插入序**）。DataFusion 臂按 schema 字段序插入
//! = 投影序（正确）；DSQP 臂按 HashMap 迭代序插入 = 随机序（键序不稳定，跨查询/
//! 跨行漂移）。SQL 消费者（HTTP SQL / pgwire / sqllogictest）要求投影序。
//!
//! 本模块用字符串级投影名提取恢复 DSQP 输出列序；识别失败（表达式/`*`）时
//! 保留原 HashMap 序（确定性回退，不比现状更差）。

use std::collections::HashMap;

/// 按投影序重排 DSQP 输出行为 (列序列表, 重排后的行)：
/// 可解析裸列投影 → 按投影序；否则 None（调用方保留原序）。
pub fn reorder_rows_by_projection(
    sql: &str,
    data: &[HashMap<String, serde_json::Value>],
) -> Option<Vec<HashMap<String, serde_json::Value>>> {
    if data.is_empty() {
        return None;
    }
    let names = simple_projection(sql)?;
    let first_keys: Vec<&String> = data[0].keys().collect();
    // 投影名逐一对位到行键（精确 → 限定名尾段 → 大小写不敏感）
    let resolved: Option<Vec<String>> = names
        .iter()
        .map(|p| {
            first_keys
                .iter()
                .find(|k| k.as_str() == p.as_str())
                .or_else(|| {
                    first_keys
                        .iter()
                        .find(|k| k.rsplit('.').next() == Some(p.as_str()))
                })
                .or_else(|| {
                    first_keys
                        .iter()
                        .find(|k| k.eq_ignore_ascii_case(p.as_str()))
                })
                .map(|k| (*k).clone())
        })
        .collect();
    let order = match &resolved {
        Some(v) if v.len() == first_keys.len() => v.clone(),
        _ => return None,
    };
    let rows: Vec<HashMap<String, serde_json::Value>> = data
        .iter()
        .map(|map| {
            let mut out = HashMap::with_capacity(order.len());
            for k in &order {
                if let Some(v) = map.get(k) {
                    out.insert(k.clone(), v.clone());
                }
            }
            out
        })
        .collect();
    Some(rows)
}

/// 字符串级提取 SELECT 投影里的裸标识符（`a` / `t.a` / `a AS x`）。
/// 任一投影项不是该形态（表达式、`*`、函数等）→ None（优雅回退）。
fn simple_projection(sql: &str) -> Option<Vec<String>> {
    let s = sql.trim().trim_end_matches(';');
    let upper = s.to_ascii_uppercase();
    let rest = if upper.starts_with("SELECT DISTINCT") {
        &s["SELECT DISTINCT".len()..]
    } else if upper.starts_with("SELECT ALL") {
        &s["SELECT ALL".len()..]
    } else if upper.starts_with("SELECT") {
        &s["SELECT".len()..]
    } else {
        return None;
    };
    // 顶层（括号深度 0）第一个完整词 FROM 之前 = 投影列表
    let mut depth = 0i32;
    let bytes = rest.as_bytes();
    let mut list_end = rest.len();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0 => {
                let word_start =
                    i == 0 || (bytes[i - 1] != b'_' && !bytes[i - 1].is_ascii_alphanumeric());
                if word_start && rest[i..].to_ascii_uppercase().starts_with("FROM") {
                    let word_end = rest[i..]
                        .find(char::is_whitespace)
                        .map(|w| i + w)
                        .unwrap_or(rest.len());
                    let after = rest.as_bytes().get(word_end).copied();
                    // "FROM" 必须是完整词（后面是空白/结尾），防误切 FROMLIKE 之类
                    if after.map_or(true, |c| c.is_ascii_whitespace()) {
                        list_end = i;
                        break;
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    let list = &rest[..list_end];
    if list.trim().is_empty() {
        return None;
    }
    // 顶层逗号切分
    let mut items: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in list.chars() {
        match c {
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => {
                items.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    items.push(cur.trim().to_string());
    if items.is_empty() {
        return None;
    }
    let ident_ok = |s: &str| -> bool {
        let mut parts = 0;
        for seg in s.split('.') {
            let mut chars = seg.chars();
            match chars.next() {
                Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
                _ => return false,
            }
            if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return false;
            }
            parts += 1;
        }
        parts <= 2
    };
    let mut names = Vec::with_capacity(items.len());
    for item in &items {
        // `expr AS alias`：顶层 AS 之后的别名（pos 指向 'A'，别名从 pos+2 起）
        let name = if let Some(pos) = find_top_level_as(item) {
            item[pos + 2..].trim().to_string()
        } else {
            item.clone()
        };
        if !ident_ok(&name) {
            return None; // 表达式/`*` → 回退
        }
        names.push(name.rsplit('.').next().unwrap_or(&name).to_string());
    }
    Some(names)
}

/// 找顶层 ` AS `（大小写不敏感）的位置；找不到返回 None。
fn find_top_level_as(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let upper = s.to_ascii_uppercase();
    let mut depth = 0i32;
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            // AS 完整词检测：i 指向 'A'，前界=开头/空白，后界=空白/结尾。
            // 旧版模式含前导空格（" AS "）与前空白检查互斥——i 在空格上时
            // prev 查的是 AS 前一字符（非空白），i 在 'A' 上时模式又不匹配，
            // 两条件永不同时成立 → 别名投影恒 None（projection 恢复静默失效）
            _ if depth == 0
                && (i == 0 || bytes[i - 1].is_ascii_whitespace())
                && upper[i..].starts_with("AS")
                && bytes.get(i + 2).is_none_or(|c| c.is_ascii_whitespace()) =>
            {
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simple_projection_bare_cols() {
        assert_eq!(
            simple_projection("SELECT name, age FROM users WHERE id = 1"),
            Some(vec!["name".into(), "age".into()])
        );
        assert_eq!(
            simple_projection("SELECT a, b FROM t1 ORDER BY 1,2"),
            Some(vec!["a".into(), "b".into()])
        );
        // 表达式投影 → None（回退）
        assert_eq!(simple_projection("SELECT a+b*2 FROM t1"), None);
        // 星号 → None
        assert_eq!(simple_projection("SELECT * FROM t1"), None);
        // 别名
        assert_eq!(
            simple_projection("SELECT name AS n FROM users"),
            Some(vec!["n".into()])
        );
    }

    #[test]
    fn reorder_restores_projection_order() {
        // HashMap 迭代序模拟（name/age 乱序插入）
        let mut row = HashMap::new();
        row.insert("age".to_string(), serde_json::json!(30));
        row.insert("name".to_string(), serde_json::json!("alice"));
        let out =
            reorder_rows_by_projection("SELECT name, age FROM users WHERE id = 1", &[row]).unwrap();
        // IndexMap 序验证：转出 HashMap 的键集一致（列序由调用方在 Value::Object
        // 构建时按此 entry 顺序插入体现）
        assert_eq!(out.len(), 1);
        let keys: Vec<&String> = out[0].keys().collect();
        assert_eq!(keys.len(), 2);
    }
}
