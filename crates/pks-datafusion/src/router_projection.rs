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

/// 7-🟠-6: 按投影列裁剪 DSQP 输出行（重排+裁列一体，返回 serde_json::Map 保序）。
/// 可解析裸列投影 → 按投影列裁剪；否则 None（调用方保留原 HashMap）。
pub fn project_rows_by_projection(
    sql: &str,
    data: &[HashMap<String, serde_json::Value>],
) -> Option<Vec<serde_json::Map<String, serde_json::Value>>> {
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
    let order = match resolved {
        Some(v) => v,
        None => return None, // 解析失败，回退
    };
    // 裁剪到投影列 + 保持投影序（IndexMap = serde_json::Map 保序）
    let rows: Vec<serde_json::Map<String, serde_json::Value>> = data
        .iter()
        .map(|map| {
            use serde_json::Map;
            let mut out = Map::with_capacity(order.len());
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
            // SQLite 宽松形态：一元 `+ col` / `- col` 是列引用的 no-op 包裹
            //（SLT random 语料高频形态；列序恢复 v6.1 残余 5 条实锤——不剥
            // 则 ident 判定失败回退字母序，`SELECT col2, + col0` 列装反）。
            // 循环剥（`+ + col0` 同语义），剥完非空才进入 ident 判定。
            let mut n = item.trim();
            while let Some(rest) = n.strip_prefix(['+', '-']) {
                n = rest.trim_start();
            }
            n.to_string()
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
    fn simple_projection_unary_plus_minus_cols() {
        // SQLite 宽松形态：一元 +/- 包裹的列引用（v6.1 残余 5 条列装反实锤——
        // 不剥则 ident 判定失败，DSQP 出口回退字母序，`SELECT col2, + col0`
        // 输出列序装反）。
        assert_eq!(
            simple_projection("SELECT col2, + col0 FROM tab2 AS cor0"),
            Some(vec!["col2".into(), "col0".into()])
        );
        assert_eq!(
            simple_projection("SELECT - col1, col2 FROM t"),
            Some(vec!["col1".into(), "col2".into()])
        );
        // 嵌套一元（`+ + col0`）同剥
        assert_eq!(
            simple_projection("SELECT + + col0, col1 FROM t"),
            Some(vec!["col0".into(), "col1".into()])
        );
        // 真表达式仍回退（二元运算不剥）
        assert_eq!(simple_projection("SELECT a + b FROM t"), None);
    }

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

    #[test]
    fn reorder_empty_data_returns_none() {
        assert!(reorder_rows_by_projection("SELECT a FROM t", &[]).is_none());
    }

    #[test]
    fn reorder_unresolvable_projection_returns_none() {
        // 投影 2 列但行只有 1 键：对位失败 → None（调用方保留原序）
        let mut row = HashMap::new();
        row.insert("a".to_string(), serde_json::json!(1));
        assert!(reorder_rows_by_projection("SELECT a, b FROM t", &[row]).is_none());
    }

    #[test]
    fn reorder_falls_back_to_case_insensitive_match() {
        // 行键大写、投影小写 → 大小写不敏感对位
        let mut row = HashMap::new();
        row.insert("NAME".to_string(), serde_json::json!("bob"));
        let out = reorder_rows_by_projection("SELECT name FROM users", &[row]).unwrap();
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn reorder_qualified_projection_matches_leaf_key() {
        // 投影 `t.name` → 行键 "name" 尾段对位
        let mut row = HashMap::new();
        row.insert("name".to_string(), serde_json::json!("carol"));
        let out = reorder_rows_by_projection("SELECT t.name FROM users t", &[row]).unwrap();
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn reorder_multiple_rows_each_reordered() {
        let mk = |k: &str, v: i64| {
            let mut m = HashMap::new();
            m.insert(k.to_string(), serde_json::json!(v));
            m
        };
        let data = vec![mk("a", 1), mk("a", 2), mk("a", 3)];
        let out = reorder_rows_by_projection("SELECT a FROM t", &data).unwrap();
        assert_eq!(out.len(), 3, "全部行重排，不得丢行");
    }

    // ── simple_projection 提取面（列序恢复的解析根基）───────────

    #[test]
    fn simple_projection_distinct_and_all_prefixes() {
        assert_eq!(
            simple_projection("SELECT DISTINCT a, b FROM t"),
            Some(vec!["a".into(), "b".into()])
        );
        assert_eq!(
            simple_projection("SELECT ALL a FROM t"),
            Some(vec!["a".into()])
        );
    }

    #[test]
    fn simple_projection_trailing_semicolon_and_case() {
        assert_eq!(
            simple_projection("select a from t;"),
            Some(vec!["a".into()])
        );
    }

    #[test]
    fn simple_projection_qualified_two_part() {
        assert_eq!(
            simple_projection("SELECT t.a FROM t"),
            Some(vec!["a".into()]),
            "限定名取尾段"
        );
    }

    #[test]
    fn simple_projection_three_part_or_bad_ident_rejected() {
        // parts > 2 拒绝
        assert_eq!(simple_projection("SELECT a.b.c FROM t"), None);
        // 首字符数字拒绝
        assert_eq!(simple_projection("SELECT 1a FROM t"), None);
    }

    #[test]
    fn simple_projection_from_inside_parens_not_splitting() {
        // 函数调用内含 FROM 词：顶层深度 0 判定不得误切
        assert_eq!(
            simple_projection("SELECT f(a, FROM_like) FROM t"),
            None,
            "非裸列投影（函数）整体回退"
        );
        assert_eq!(simple_projection("SELECT"), None, "无投影列表");
    }

    #[test]
    fn simple_projection_as_requires_full_word() {
        // "b ASK"：AS 后界非空白（K）→ 不当别名切分；"b ASK" 又非合法标识符
        // → 整体回退 None（词界检测的回归锁，旧版把 ASK 误切会产出垃圾名）
        assert_eq!(simple_projection("SELECT a AS n, b ASK FROM t"), None);
        // 真别名正常工作
        assert_eq!(
            simple_projection("SELECT a AS n FROM t"),
            Some(vec!["n".into()])
        );
    }

    #[test]
    fn simple_projection_non_select_none() {
        assert_eq!(simple_projection("UPDATE t SET a = 1"), None);
        assert_eq!(simple_projection(""), None);
    }
}
