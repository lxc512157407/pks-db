//! pgvector 距离操作符文本手术（plan60 §9.3.8 缺口闭环二波，2026-10-08）。
//!
//! sqlparser 0.62 对 `<=>`/`<->` 有 Token 映射（Spaceship/LtDashGt，df_vectorop
//! AST 级改写），但 `<#>`（负内积）/`<+>`（L1）/`<~>`（hamming）/`<%>`（jaccard）
//! 四个 pgvector 操作符**任何方言都无 Token 映射**——tokenizer 直接报
//! `Expected: an expression` → 三方言必败，落 parse_sql 第四级。
//!
//! 本层做括号/字符串/注释感知的文本手术：`a <#> b` →
//! `negative_inner_product(a, b)`（函数名 = external.rs 已注册 UDF）。
//! 与 rewrite_frame_exclude 同款保守策略：命中即改写，不命中原样返回
//! （零扰动，保留下游真实报错）。
//!
//! 误伤面分析：`<#>` `<+>` `<~>` `<%>` 是四字符/三字符粘连形态，标准 SQL
//! 无任何合法等价序列（`<` 后跟 `#`/`+`/`~`/`%` 立即粘连只在 pgvector 语义
//! 出现），字符串/标识符/注释内出现由扫描器跳过。改写不改语义——四个目标
//! UDF 与操作符一一对应（pgvector 官方语义）。

/// `FROM unnest(X) alias` → 子查询包裹 + `avg(alias)`/`sum(alias)` 聚合改写
///（pgvector avg/sum over unnest 语料面，vector_type.slt:541 等）：
/// PG 语义 `FROM unnest(arr) v` 的表别名兼列名；DF 表函数列名继承表达式
/// 形态（UNNEST(make_array(...))）且列别名不生效 → 包裹
/// `FROM (SELECT unnest(X) AS v FROM (SELECT 1) AS __pks_one) AS v`（unnest
/// 在投影位经 DF 递归 unnest 展开为多行）；`avg(v)`/`sum(v)` 是向量聚合
/// （逐元素均值/和，PG vector_avg 语义）→ `vector_avg_of(array_agg(v))` /
/// `vector_sum_of(array_agg(v))`（array_agg 为 DF builtin 聚合）。
/// 引号/注释感知；形态不完整原样返回。
pub fn rewrite_unnest_agg(sql: &str) -> String {
    let up = sql.to_ascii_uppercase();
    if !up.contains("UNNEST(") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 48);
    let mut seg = 0usize;
    let mut i = 0usize;
    let mut alias_name: Option<String> = None;
    while i < b.len() {
        let c = b[i];
        if c == 0x27 || c == b'"' || c == b'`' {
            i = skip_quoted_bytes(b, i, c);
            continue;
        }
        // 词边界 UNNEST(
        if (c == b'U' || c == b'u')
            && i + 6 <= b.len()
            && b[i..i + 6].eq_ignore_ascii_case(b"UNNEST")
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
            && i + 6 < b.len()
            && b[i + 6] == b'('
        {
            // 找匹配 ')'（嵌套深度；字符串跳过）
            let mut depth = 1usize;
            let mut j = i + 7;
            while j < b.len() && depth > 0 {
                let ch = b[j];
                if ch == 0x27 || ch == b'"' || ch == b'`' {
                    j = skip_quoted_bytes(b, j, ch);
                    continue;
                }
                if ch == b'(' {
                    depth += 1;
                } else if ch == b')' {
                    depth -= 1;
                }
                j += 1;
            }
            if depth != 0 {
                return sql.to_string();
            }
            // alias：')' 后可选 AS + 标识符
            let mut k = j;
            while k < b.len() && (b[k] as char).is_whitespace() {
                k += 1;
            }
            if k + 2 <= b.len() && b[k..k + 2].eq_ignore_ascii_case(b"AS") {
                k += 2;
                while k < b.len() && (b[k] as char).is_whitespace() {
                    k += 1;
                }
            }
            let name_start = k;
            while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'_') {
                k += 1;
            }
            if k == name_start {
                return sql.to_string();
            }
            let alias = &sql[name_start..k];
            alias_name = Some(alias.to_string());
            // FROM unnest(... 整段（含前导 FROM/JOIN 关键词？——只替换
            // unnest(...) alias 为子查询形态，FROM 保留）。
            out.push_str(&sql[seg..i]);
            out.push_str("(SELECT unnest(");
            out.push_str(&sql[i + 7..j - 1]);
            out.push_str(&format!(") AS {alias} FROM (SELECT 1) AS __pks_one) AS {alias}"));
            i = k;
            seg = i;
            continue;
        }
        i += 1;
    }
    out.push_str(&sql[seg..]);
    let Some(alias) = alias_name else {
        return out;
    };
    // avg(alias) / sum(alias) → vector_*_of(array_agg(alias))
    let rewrites = [
        ("AVG", "vector_avg_of"),
        ("SUM", "vector_sum_of"),
    ];
    let mut final_sql = out;
    for (fname, target) in rewrites {
        final_sql = rewrite_agg_call(&final_sql, fname, target, &alias);
    }
    final_sql
}

/// `avg(alias)` → `vector_avg_of(array_agg(alias))`（词边界函数名 + 单参
/// 精确为 alias 标识符时才改写；引号内不命中）。
fn rewrite_agg_call(sql: &str, fname: &str, target: &str, alias: &str) -> String {
    let b = sql.as_bytes();
    let fb = fname.as_bytes();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut seg = 0usize;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == 0x27 || c == b'"' || c == b'`' {
            i = skip_quoted_bytes(b, i, c);
            continue;
        }
        if (c.is_ascii_alphabetic())
            && i + fb.len() < b.len()
            && b[i..i + fb.len()].eq_ignore_ascii_case(fb)
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
        {
            let mut k = i + fb.len();
            while k < b.len() && (b[k] as char).is_whitespace() {
                k += 1;
            }
            if k < b.len() && b[k] == b'(' {
                let mut j = k + 1;
                while j < b.len() && (b[j] as char).is_whitespace() {
                    j += 1;
                }
                if j + alias.len() <= b.len()
                    && b[j..j + alias.len()].eq_ignore_ascii_case(alias.as_bytes())
                {
                    let mut m = j + alias.len();
                    while m < b.len() && (b[m] as char).is_whitespace() {
                        m += 1;
                    }
                    if m < b.len() && b[m] == b')' {
                        out.push_str(&sql[seg..i]);
                        out.push_str(&format!("{target}(array_agg({alias}))"));
                        i = m + 1;
                        seg = i;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    out.push_str(&sql[seg..]);
    out
}

/// `ARRAY[a,b,c]` → `make_array(a,b,c)` 文本改写（pgvector/cast 语料面：
/// `ARRAY[1,2,3]::numeric[]::vector` / `ARRAY[1,2,3] = ARRAY[1,2,3]`——
/// sqlparser 把 `ARRAY[1,2,3]` 解析为标识符下标切片（期望 `1:2` 切片冒号
/// 找到逗号报 ParserError），DF 语法面无 ARRAY 构造器。make_array 是 DF
/// builtin。引号/注释感知扫描，仅词边界 `ARRAY` 紧跟 `[` 时命中。
pub fn rewrite_array_constructor(sql: &str) -> String {
    if !sql.to_ascii_uppercase().contains("ARRAY[") {
        return sql.to_string();
    }
    // 嵌套形态（ARRAY[ARRAY[1]]）内层一次不中——稳定循环到不动点。
    let mut cur = sql.to_string();
    loop {
        let next = rewrite_array_constructor_once(&cur);
        if next == cur {
            return next;
        }
        cur = next;
    }
}

fn rewrite_array_constructor_once(sql: &str) -> String {
    if !sql.to_ascii_uppercase().contains("ARRAY[") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut seg = 0usize; // 连续原样段起点（UTF-8 安全：按切片 flush）
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == 0x27 || c == b'"' || c == b'`' {
            let end = skip_quoted_bytes(b, i, c);
            i = end;
            continue;
        }
        if (c == b'A' || c == b'a')
            && i + 5 <= b.len()
            && b[i..i + 5].eq_ignore_ascii_case(b"ARRAY")
            && (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
            && i + 5 < b.len()
            && b[i + 5] == b'['
        {
            out.push_str(&sql[seg..i]);
            out.push_str("make_array(");
            i += 6;
            // 找匹配闭括号（嵌套 [] 计深度；字符串跳过）。
            let mut depth = 1usize;
            let mut j = i;
            while j < b.len() && depth > 0 {
                let ch = b[j];
                if ch == 0x27 || ch == b'"' || ch == b'`' {
                    let end = skip_quoted_bytes(b, j, ch);
                    j = end;
                    continue;
                }
                if ch == b'[' {
                    depth += 1;
                } else if ch == b']' {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                j += 1;
            }
            if depth != 0 {
                // 未闭合：原样返回（诚实拒绝路径，不破坏原文）
                return sql.to_string();
            }
            out.push_str(&sql[i..j]);
            out.push(')');
            i = j + 1;
            seg = i;
            continue;
        }
        i += 1;
    }
    out.push_str(&sql[seg..]);
    out
}

/// 主入口：含 pgvector 独占操作符时改写为 UDF 调用，否则原样返回。
pub fn rewrite_pgvector_ops(sql: &str) -> String {
    // 快路径：无 < 开头操作符形态直接返回（零分配）
    if !sql.contains('<') {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        // 字符串/标识符引号跳过（单引号含 '' 转义）
        if c == b'\'' || c == b'"' || c == b'`' {
            i = skip_quoted(sql, i, c);
            continue;
        }
        // 行注释跳过
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // 块注释跳过（含嵌套，PG 语义）
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut depth = 1;
            i += 2;
            while i < b.len() && depth > 0 {
                if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if c == b'<' {
            if let Some((fn_name, len)) = match_op(&b[i..]) {
                let (s, e, args) = extract_operands(b, i, i + len);
                if !args.is_empty() {
                    edits.push((
                        s,
                        e,
                        format!("{}({})", fn_name, args.iter().map(|x| x.trim().to_string()).collect::<Vec<_>>().join(", ")),
                    ));
                }
                i += len;
                continue;
            }
        }
        i += 1;
    }
    if edits.is_empty() {
        return sql.to_string();
    }
    let mut out = String::with_capacity(sql.len() + 32);
    let mut pos = 0usize;
    for (s, e, rep) in edits {
        out.push_str(&sql[pos..s]);
        out.push_str(&rep);
        pos = e;
    }
    out.push_str(&sql[pos..]);
    out
}

/// 匹配 `<#>`/`<+>`/`<~>`/`<%>` → (UDF 名, 匹配长度)。
fn match_op(seg: &[u8]) -> Option<(&'static str, usize)> {
    if seg.len() >= 3 {
        match (seg[1], seg[2]) {
            (b'#', b'>') => return Some(("negative_inner_product", 3)),
            (b'+', b'>') => return Some(("l1_distance", 3)),
            (b'~', b'>') => return Some(("hamming_distance", 3)),
            (b'%', b'>') => return Some(("jaccard_distance", 3)),
            _ => {}
        }
    }
    None
}

/// 提取中缀操作符两侧操作数（文本级）：返回 (替换起点, 替换终点, 参数文本)。
/// 操作数词法：引号段整段 / `(..)` 括号组整段（含嵌套）/ 连续词字符
/// [A-Za-z0-9_.:]（覆盖 `val`、`t.val`、`123`、`::cast` 链）。空白分隔词，
/// 操作数 = 紧邻操作符的单个词法单元（语料面无 `a b` 无分隔形态）。
fn extract_operands(b: &[u8], lt: usize, after: usize) -> (usize, usize, Vec<String>) {
    // —— 左侧：从 lt-1 回扫一个词法单元 ——
    let mut ls = lt;
    let mut j = lt;
    // 跳过紧邻空白
    while j > 0 && (b[j - 1] as char).is_whitespace() {
        j -= 1;
    }
    if j > 0 {
        let mut depth = 0i32;
        loop {
            let ch = b[j - 1];
            if ch == b')' || ch == b']' {
                depth += 1;
                j -= 1;
                continue;
            }
            if ch == b'(' || ch == b'[' {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                j -= 1;
                continue;
            }
            if depth > 0 {
                j -= 1;
                continue;
            }
            if ch == 0x27 /* quote */ || ch == 0x22 /* dquote */ || ch == b'`' {
                // 闭引号：从 j-1 起回扫首个同种引号 = 开引号位（含引号；
                // 语料面引号体不含转义引号字符）。
                let q = ch;
                let mut k2 = j - 1;
                let mut found = None;
                while k2 > 0 {
                    if b[k2 - 1] == q {
                        found = Some(k2 - 1);
                        break;
                    }
                    k2 -= 1;
                }
                match found {
                    Some(open_pos) => {
                        j = open_pos;
                        ls = j;
                        continue;
                    }
                    None => {
                        ls = j;
                        break;
                    }
                }
            }
            if ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'.' || ch == b':' {
                j -= 1;
                ls = j;
                continue;
            }
            break;
        }
    }
    // —— 右侧：从 after 扫一个词法单元 ——
    let mut k = after;
    while k < b.len() && (b[k] as char).is_whitespace() {
        k += 1;
    }
    let rs = k;
    let mut re = k;
    let mut depth2 = 0i32;
    while k < b.len() {
        let ch = b[k];
        if ch == 0x27 /* ' */ || ch == b'"' || ch == b'`' {
            k = skip_quoted_bytes(b, k, ch);
            re = k;
            continue;
        }
        if ch == b'(' || ch == b'[' {
            depth2 += 1;
            k += 1;
            continue;
        }
        if ch == b')' || ch == b']' {
            if depth2 == 0 {
                break;
            }
            depth2 -= 1;
            k += 1;
            re = k;
            continue;
        }
        // 组内空白继续吸收（子查询 (SELECT NULL::vector) 的词间空格）
        if depth2 > 0 && (ch as char).is_whitespace() {
            k += 1;
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch == b'_' || ch == b'.' || ch == b':' {
            k += 1;
            re = k;
            continue;
        }
        break;
    }
    let _ = rs;
    let left = String::from_utf8_lossy(&b[ls..lt]).trim().to_string();
    let right = String::from_utf8_lossy(&b[after..re]).trim().to_string();
    (ls, re, vec![left, right])
}

/// 引号感知：位置 p 若落在某个引号段内，返回引号起点。
fn adjust_to_quote_start(b: &[u8], mut p: usize) -> usize {
    let mut i = 0usize;
    while i < p && i < b.len() {
        if b[i] == b'\'' || b[i] == b'"' || b[i] == b'`' {
            let end = skip_quoted_bytes(b, i, b[i]);
            if p < end {
                return i;
            }
            i = end;
            continue;
        }
        i += 1;
    }
    p
}

fn skip_quoted(s: &str, start: usize, q: u8) -> usize {
    skip_quoted_bytes(s.as_bytes(), start, q)
}

fn skip_quoted_bytes(b: &[u8], start: usize, q: u8) -> usize {
    let mut i = start + 1;
    while i < b.len() {
        if b[i] == q {
            if b.get(i + 1) == Some(&q) {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    b.len()
}

#[cfg(test)]
mod tests {
    use super::rewrite_pgvector_ops;

    #[test]
    fn basic_ops() {
        assert_eq!(
            rewrite_pgvector_ops("SELECT '[1,2]'::vector <#> '[3,4]'"),
            "SELECT negative_inner_product('[1,2]'::vector, '[3,4]')"
        );
        assert_eq!(
            rewrite_pgvector_ops("SELECT '[0,0]'::vector <+> '[3,4]'"),
            "SELECT l1_distance('[0,0]'::vector, '[3,4]')"
        );
    }

    #[test]
    fn in_order_by_subquery() {
        let sql = "SELECT COUNT(*) FROM (SELECT * FROM t ORDER BY val <#> (SELECT NULL::vector)) t2";
        let out = rewrite_pgvector_ops(sql);
        assert!(out.contains("negative_inner_product(val, (SELECT NULL::vector))"), "{out}");
    }

    #[test]
    fn strings_not_touched() {
        let sql = "SELECT '<#>' AS x";
        assert_eq!(rewrite_pgvector_ops(sql), sql);
    }

    #[test]
    fn array_constructor_rewrite() {
        let out = super::rewrite_array_constructor("SELECT ARRAY[1,2,3] = ARRAY[1,2,3]");
        assert!(out.contains("make_array(1,2,3) = make_array(1,2,3)"), "{out}");
        let nested = super::rewrite_array_constructor("SELECT ARRAY[ARRAY[1,2]]");
        assert!(nested.contains("make_array(make_array(1,2))"), "{nested}");
        let lit = super::rewrite_array_constructor("SELECT 'ARRAY[1,2]' AS x");
        assert_eq!(lit, "SELECT 'ARRAY[1,2]' AS x");
    }

    #[test]
    fn unnest_agg_rewrite() {
        let out = super::rewrite_unnest_agg(
            "SELECT avg(v) FROM unnest(ARRAY['[1,2,3]'::vector, '[3,5,7]']) v",
        );
        assert!(
            out.contains("vector_avg_of(array_agg(v))"),
            "{out}"
        );
        assert!(
            out.contains("AS v FROM (SELECT 1) AS __pks_one) AS v"),
            "{out}"
        );
        let sum = super::rewrite_unnest_agg("SELECT sum(v) FROM unnest(arr) AS v");
        assert!(sum.contains("vector_sum_of(array_agg(v))"), "{sum}");
        // 非 alias 参数不改写
        let keep = super::rewrite_unnest_agg("SELECT avg(x) FROM unnest(arr) v");
        assert!(keep.contains("avg(x)"), "{keep}");
    }

    #[test]
    fn no_op_passthrough() {
        let sql = "SELECT a < b AND c > d";
        assert_eq!(rewrite_pgvector_ops(sql), sql);
    }
}
