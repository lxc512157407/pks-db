//! 窗口帧 EXCLUDE 文本手术（pg-olap-gap-map §仍缺-1，2026-10-03 设计定稿）。
//!
//! sqlparser 0.62 的 `parse_window_frame` 只认 UNITS+bounds，不认其后的 EXCLUDE
//! 尾段（CURRENT ROW/GROUP/TIES/NO OTHERS）→ 含 EXCLUDE 的语句三方言必败，落
//! parse_sql 第四级；DataFusion 54 同样不支持（DF 上游无 FrameExclude）。本层做
//! 括号/字符串/注释感知的文本手术，锚点 = `OVER (` 括号内**顶层** EXCLUDE 词——
//! UNPIVOT `EXCLUDE NULLS`、DuckDB `SELECT * EXCLUDE (col)` 均无 OVER 锚点，
//! 天然不误伤。
//!
//! 语义分层：
//! - **EXCLUDE NO OTHERS**：默认语义，剥段免费（任意聚合、任意帧单位，含 ROWS）。
//! - **EXCLUDE CURRENT ROW / GROUP / TIES**：差分改写 `full − peer (+self)`。
//!   正确性前提 = peer 组对帧原子（整组同进退）：限 RANGE/GROUPS 帧 + 缺省帧
//!   （RANGE UNBOUNDED PRECEDING..CURRENT ROW），且帧必含当前行（start 非
//!   FOLLOWING、end 非 PRECEDING）；聚合限 SUM/COUNT/AVG。ROWS 帧及其余形态
//!   （peer 边界依赖物理行序，文本层不可表达）诚实拒绝。
//!
//! 差分恒等式（F=原帧，P=peer 组含自身，S=当前行）：
//! - CURRENT ROW：agg(F∖{cur}) = agg(F) − agg(S)
//! - GROUP：agg(F∖P) = agg(F) − agg(P)
//! - TIES：agg(F∖(P∖{cur})) = agg(F) − agg(P) + agg(S)
//!
//! 三窗口的文本重除：F = 原帧逐字保留；P = `RANGE BETWEEN CURRENT ROW AND
//! CURRENT ROW`（RANGE 值等价区间恰为 peer 组，与 ORDER BY 键类型无关，无需
//! 复制偏移量）；S = `ROWS BETWEEN CURRENT ROW AND CURRENT ROW`（恰当前行）。
//!
//! 空/全 NULL 帧语义对齐（SQL：SUM/AVG 空集=NULL，COUNT=0）：
//! - 差分计数 `cnt_F − cnt_A (+cnt_B)` = 排除后集合的非 NULL x 计数；=0 ⟺ 排除
//!   后无非 NULL 值 ⟹ SUM/AVG 应为 NULL → `CASE WHEN … = 0 THEN NULL`。
//! - SUM 差分须 COALESCE 掉 A/B 侧：A 集全 NULL 时 SQL SUM(A)=NULL，裸减会
//!   把 S_F−NULL 毒化成 NULL（真值 = S_F−0）。
//! - AVG 用 `diff_sum * 1.0 / diff_cnt`：DF/arrow 的 `/` 对整数列是**截断整除**
//!   （datafusion-physical-expr `Operator::Divide` → arrow `downcast_integer!`
//!   → `div_checked`，无 Float64 升级），`*1.0` 强制 Float64——与 DF 自身
//!   AVG(int)=Float64 一致；decimal 列降级 float（与仓内 numeric 降级立场同，
//!   见 gap-map §追加二②）。
//!
//! 其余诚实拒绝形态（原样返回，让下游 sqlparser/DF 报真实 ParserError——与
//! rewrite_order_by_all 的保守跳过同策略）：ROWS 帧、start=FOLLOWING /
//! end=PRECEDING（当前行可能不在帧内，P⊆F 不成立）、无 ORDER BY（peer=全分
//! 区且 DF 的 RANGE CC 窗口要求排序）、聚合非 SUM/COUNT/AVG、DISTINCT/FILTER
//! 参数（distinct 集合差不满足线性）、命名窗口基底 `OVER (w EXCLUDE …)`
//! （基底帧不可见）、语句内任一 EXCLUDE 不可改写 → **整条**零扰动。

use super::rewrite_partition::matching_paren;

/// 窗口帧 EXCLUDE 手术主入口：可改写形态差分改写，其余原样返回（零扰动）。
pub fn rewrite_frame_exclude(sql: &str) -> String {
    // 快路径：双 token 缺一即无窗口帧 EXCLUDE（零分配直接返回）
    let up = sql.to_ascii_uppercase();
    if !up.contains("EXCLUDE") || !up.contains("OVER") {
        return sql.to_string();
    }
    let b = sql.as_bytes();
    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == b'\'' || c == b'"' || c == b'`' {
            i = skip_quoted(sql, i, c);
            continue;
        }
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            i = skip_line_comment(b, i);
            continue;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(sql, i);
            continue;
        }
        if (c.is_ascii_alphabetic() || c == b'_')
            && (i == 0 || !is_word_byte(b[i - 1]))
            && i + 4 <= b.len()
            && b[i..i + 4].eq_ignore_ascii_case(b"OVER")
            && !b.get(i + 4).copied().map(is_word_byte).unwrap_or(false)
        {
            let mut j = i + 4;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if b.get(j) == Some(&b'(') {
                if let Some(close) = matching_paren(sql, j) {
                    match analyze_over(sql, i, j, close) {
                        Ok(Some(edit)) => edits.push(edit),
                        Ok(None) => {}
                        Err(()) => return sql.to_string(), // 诚实拒绝：整条原样
                    }
                    i = close + 1;
                    continue;
                }
            }
        }
        i += 1;
    }
    if edits.is_empty() {
        return sql.to_string();
    }
    // 嵌套窗口保护：外层替换文本内嵌的是原始 arg 文本，会丢内层 edit → 整条放弃
    for a in 0..edits.len() {
        for bb in a + 1..edits.len() {
            let (s1, e1, _) = &edits[a];
            let (s2, e2, _) = &edits[bb];
            if s1 < e2 && s2 < e1 {
                return sql.to_string();
            }
        }
    }
    let mut out = sql.to_string();
    for (s, e, r) in edits.iter().rev() {
        out.replace_range(*s..*e, r);
    }
    out
}

#[derive(Clone, Copy, PartialEq)]
enum ExcludeKind {
    NoOthers,
    CurrentRow,
    Group,
    Ties,
}

/// 单个 OVER(...) 的分析：无 EXCLUDE → Ok(None)；可改写 → Ok(Some(edit))；
/// 不可改写 → Err（调用方整条放弃）。
fn analyze_over(
    sql: &str,
    over_start: usize,
    over_open: usize,
    over_close: usize,
) -> Result<Option<(usize, usize, String)>, ()> {
    let content = &sql[over_open + 1..over_close];
    let Some(ex_rel) = find_top_level_exclude(content) else {
        return Ok(None);
    };
    // kind 词解析：EXCLUDE 之后到闭括号必须恰为 kind（无尾随杂质）
    let after = &content[ex_rel + 7..];
    let kind = classify_kind(after)?;
    if kind == ExcludeKind::NoOthers {
        // 剥段免费：默认语义，聚合/帧单位无关。span 须从 OVER 词起点起——
        // 若从 `(` 起而替换文本又带 OVER 词，会产出 `OVER OVER (` 双词
        let kept = content[..ex_rel].trim_end();
        return Ok(Some((over_start, over_close + 1, format!("OVER ({kept})"))));
    }
    let before = &content[..ex_rel];
    // 帧/wspec 切分：顶层 ROWS|RANGE|GROUPS 词且后随合法 bound 形态才算帧起点
    // （列名恰为 rows/range 的误报由 plausibility 校验排除）
    let (wspec, frame): (&str, Option<&str>) = match find_frame_keyword(before) {
        Some((fk, fl)) => (&before[..fk], Some(&before[fk..])),
        None => (before, None),
    };
    let wspec_t = wspec.trim_end();
    // peer 语义前提：窗口必须有序（无 ORDER BY 时全体 peer，且 DF 的 RANGE
    // CURRENT ROW 窗口要求排序键）
    if !has_top_level_order_by(wspec_t) {
        return Err(());
    }
    if let Some(f) = frame {
        let f_t = f.trim();
        let units_end = first_word_len(f_t)?;
        if f_t[..units_end].eq_ignore_ascii_case("ROWS") {
            return Err(()); // peer 边界依赖物理行序，文本层不可表达
        }
        check_bounds(&f_t[units_end..])?;
    }
    let (name_start, name, arg) = extract_agg_call(sql, over_start)?;
    let arg_t = arg.trim();
    // DISTINCT 集合差非线性、FILTER 语义无法在差分窗口复刻 → 拒绝
    let up_arg = arg_t.to_ascii_uppercase();
    if up_arg.contains("DISTINCT") || up_arg.contains("FILTER") {
        return Err(());
    }
    // 三窗口重建（wspec 逐字保留，帧按上面校验过的形态）
    let w1 = match frame {
        Some(f) => format!("({wspec_t} {})", f.trim()),
        None => format!("({wspec_t})"), // 缺省帧 = RANGE UNBOUNDED PRECEDING..CURRENT ROW
    };
    let wp = format!("({wspec_t} RANGE BETWEEN CURRENT ROW AND CURRENT ROW)");
    let wself = format!("({wspec_t} ROWS BETWEEN CURRENT ROW AND CURRENT ROW)");
    let (wa, wb): (&String, Option<&String>) = match kind {
        ExcludeKind::CurrentRow => (&wself, None),
        ExcludeKind::Group => (&wp, None),
        ExcludeKind::Ties => (&wp, Some(&wself)),
        ExcludeKind::NoOthers => unreachable!(),
    };
    // 差分计数：排除后集合的非 NULL x 计数（COUNT 恒非 NULL，可作 SUM/AVG 的
    // 空帧守卫）；差分和：A/B 侧 COALESCE 防 NULL 毒化
    let cnt = |w: &String| format!("COUNT({arg_t}) OVER {w}");
    let sm = |w: &String| format!("SUM({arg_t}) OVER {w}");
    let mut diff_cnt = format!("({}) - ({})", cnt(&w1), cnt(wa));
    let mut diff_sum = format!("({}) - COALESCE(({}), 0)", sm(&w1), sm(wa));
    if let Some(bside) = wb {
        diff_cnt = format!("({diff_cnt}) + ({})", cnt(bside));
        diff_sum = format!("({diff_sum}) + COALESCE(({}), 0)", sm(bside));
    }
    let repl = match name.to_ascii_uppercase().as_str() {
        "COUNT" => diff_cnt,
        "SUM" => format!("CASE WHEN {diff_cnt} = 0 THEN NULL ELSE {diff_sum} END"),
        "AVG" => format!(
            "CASE WHEN {diff_cnt} = 0 THEN NULL ELSE ({diff_sum}) * 1.0 / ({diff_cnt}) END"
        ),
        _ => return Err(()),
    };
    Ok(Some((name_start, over_close + 1, repl)))
}

/// kind 词解析：EXCLUDE 后到闭括号必须恰为 CURRENT ROW / GROUP / TIES / NO
/// OTHERS（内部多空白容忍，尾随杂质拒绝）。
fn classify_kind(after: &str) -> Result<ExcludeKind, ()> {
    let norm = after
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_uppercase();
    match norm.as_str() {
        "NO OTHERS" => Ok(ExcludeKind::NoOthers),
        "CURRENT ROW" => Ok(ExcludeKind::CurrentRow),
        "GROUP" => Ok(ExcludeKind::Group),
        "TIES" => Ok(ExcludeKind::Ties),
        _ => Err(()),
    }
}

/// OVER 括号内顶层（深度 0）EXCLUDE 词定位（字符串/注释感知、词边界）。
fn find_top_level_exclude(content: &str) -> Option<usize> {
    let b = content.as_bytes();
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if in_sq {
            if c == b'\'' {
                in_sq = false;
            }
            i += 1;
            continue;
        }
        if in_dq {
            if c == b'"' {
                in_dq = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' => in_sq = true,
            b'"' => in_dq = true,
            b'-' if b.get(i + 1) == Some(&b'-') => i = skip_line_comment(b, i),
            b'/' if b.get(i + 1) == Some(&b'*') => i = skip_block_comment(content, i),
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0
                && (c.is_ascii_alphabetic() || c == b'_')
                && (i == 0 || !is_word_byte(b[i - 1]))
                && i + 7 <= b.len()
                && b[i..i + 7].eq_ignore_ascii_case(b"EXCLUDE")
                && !b.get(i + 7).copied().map(is_word_byte).unwrap_or(false) =>
            {
                return Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// wspec 内顶层帧起点定位：词 ∈ {ROWS, RANGE, GROUPS} 且后随合法 bound 形态
/// （防 PARTITION BY/ORDER BY 表达式中的同名列名误报）。
fn find_frame_keyword(before: &str) -> Option<(usize, usize)> {
    let b = before.as_bytes();
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if in_sq {
            if c == b'\'' {
                in_sq = false;
            }
            i += 1;
            continue;
        }
        if in_dq {
            if c == b'"' {
                in_dq = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' => in_sq = true,
            b'"' => in_dq = true,
            b'-' if b.get(i + 1) == Some(&b'-') => i = skip_line_comment(b, i),
            b'/' if b.get(i + 1) == Some(&b'*') => i = skip_block_comment(before, i),
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0
                && (c.is_ascii_alphabetic() || c == b'_')
                && (i == 0 || !is_word_byte(b[i - 1])) =>
            {
                let mut e = i;
                while e < b.len() && is_word_byte(b[e]) {
                    e += 1;
                }
                let up = before[i..e].to_ascii_uppercase();
                if matches!(up.as_str(), "ROWS" | "RANGE" | "GROUPS")
                    && frame_keyword_plausible(&before[e..])
                {
                    return Some((i, e - i));
                }
                i = e;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// 帧词合理性：后随 token 首词 ∈ {BETWEEN, UNBOUNDED, CURRENT} 或次词 ∈
/// {PRECEDING, FOLLOWING}（覆盖 `ROWS 3 PRECEDING` / `RANGE '1 day' FOLLOWING`
/// 等单 bound 形态；字符串字面量已折叠为 Q）。
fn frame_keyword_plausible(rest: &str) -> bool {
    let toks = tokenize_words(rest);
    let up = |s: &String| s.to_ascii_uppercase();
    if let Some(w) = toks.first().map(up) {
        if matches!(w.as_str(), "BETWEEN" | "UNBOUNDED" | "CURRENT") {
            return true;
        }
    }
    toks.get(1)
        .map(up)
        .map(|w| w == "PRECEDING" || w == "FOLLOWING")
        .unwrap_or(false)
}

/// wspec 顶层 ORDER BY 存在性（peer 语义 + DF RANGE 窗口排序要求）。
fn has_top_level_order_by(s: &str) -> bool {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if in_sq {
            if c == b'\'' {
                in_sq = false;
            }
            i += 1;
            continue;
        }
        if in_dq {
            if c == b'"' {
                in_dq = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' => in_sq = true,
            b'"' => in_dq = true,
            b'-' if b.get(i + 1) == Some(&b'-') => i = skip_line_comment(b, i),
            b'/' if b.get(i + 1) == Some(&b'*') => i = skip_block_comment(s, i),
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ if depth == 0
                && (c.is_ascii_alphabetic() || c == b'_')
                && (i == 0 || !is_word_byte(b[i - 1]))
                && i + 5 <= b.len()
                && b[i..i + 5].eq_ignore_ascii_case(b"ORDER")
                && !b.get(i + 5).copied().map(is_word_byte).unwrap_or(false) =>
            {
                // 下一词须为 BY（ORDER BY 才算排序子句）
                let mut j = i + 5;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j + 2 <= b.len()
                    && b[j..j + 2].eq_ignore_ascii_case(b"BY")
                    && !b.get(j + 2).copied().map(is_word_byte).unwrap_or(false)
                {
                    return true;
                }
                i += 5;
            }
            _ => {}
        }
        i += 1;
    }
    false
}

/// 帧边界校验：当前行必在帧内（start 非 FOLLOWING、end 非 PRECEDING）——这是
/// P ⊆ F（peer 组原子性可用的前提）与差分恒等式成立的充要条件。
fn check_bounds(bounds: &str) -> Result<(), ()> {
    let toks: Vec<String> = tokenize_words(bounds)
        .iter()
        .map(|t| t.to_ascii_uppercase())
        .collect();
    if toks.is_empty() {
        return Err(());
    }
    if toks[0] == "BETWEEN" {
        let ands: Vec<usize> = toks
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, t)| t.as_str() == "AND")
            .map(|(i, _)| i)
            .collect();
        if ands.len() != 1 {
            return Err(()); // 多 AND（括号内 AND 等）→ 保守拒绝
        }
        let and = ands[0];
        side_ok(&toks[1..and], Side::Start)?;
        side_ok(&toks[and + 1..], Side::End)
    } else {
        // 单 bound 形态 = start，end 隐含 CURRENT ROW（必含当前行）
        side_ok(&toks, Side::Start)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Side {
    Start,
    End,
}

/// 帧文本首词（帧单位词）长度；空/非词起头 → Err。
fn first_word_len(s: &str) -> Result<usize, ()> {
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    let start = i;
    while i < b.len() && is_word_byte(b[i]) {
        i += 1;
    }
    if i == start {
        return Err(());
    }
    Ok(i)
}

fn side_ok(toks: &[String], side: Side) -> Result<(), ()> {
    let Some(last) = toks.last() else {
        return Err(());
    };
    match last.as_str() {
        "PRECEDING" => {
            if side == Side::End {
                Err(()) // end PRECEDING：帧止于当前行之前，当前行不在帧内
            } else {
                Ok(())
            }
        }
        "FOLLOWING" => {
            if side == Side::Start {
                Err(()) // start FOLLOWING：帧始于当前行之后
            } else {
                Ok(())
            }
        }
        "ROW" => {
            if toks.len() >= 2 && toks[toks.len() - 2] == "CURRENT" {
                Ok(()) // CURRENT ROW 两侧合法（RANGE/GROUPS 语义均含 peer 组）
            } else {
                Err(())
            }
        }
        _ => Err(()),
    }
}

/// 引号/注释感知分词（字符串字面量折叠为 Q，保 bound 尾词判定不被
/// `INTERVAL '1 day' PRECEDING` 等内嵌空白字面量干扰）。
fn tokenize_words(s: &str) -> Vec<String> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if c == b'\'' || c == b'"' || c == b'`' {
            i = skip_quoted(s, i, c);
            out.push("Q".to_string());
            continue;
        }
        if c == b'-' && b.get(i + 1) == Some(&b'-') {
            i = skip_line_comment(b, i);
            continue;
        }
        if c == b'/' && b.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(s, i);
            continue;
        }
        let start = i;
        while i < b.len() {
            let c2 = b[i];
            if c2.is_ascii_whitespace()
                || c2 == b'\''
                || c2 == b'"'
                || c2 == b'`'
                || (c2 == b'-' && b.get(i + 1) == Some(&b'-'))
                || (c2 == b'/' && b.get(i + 1) == Some(&b'*'))
            {
                break;
            }
            i += 1;
        }
        if i == start {
            i += 1; // 单符号 token（括号/逗号等）
        }
        out.push(s[start..i].to_string());
    }
    out
}

/// OVER 前的聚合调用定位：over 词起点向左跳空白 → 必为 `)` → 反向括号配对 →
/// 函数名（词字符回扫 + 边界校验，限定符 `.` / 表达式形态拒绝）。
/// 返回 (函数名起始, 函数名, 参数原文 span)。
fn extract_agg_call(sql: &str, over_start: usize) -> Result<(usize, String, &str), ()> {
    let b = sql.as_bytes();
    let mut j = over_start;
    while j > 0 && b[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    if j == 0 || b[j - 1] != b')' {
        return Err(());
    }
    let close = j - 1;
    let open = matching_paren_rev(sql, close).ok_or(())?;
    let mut e = open;
    while e > 0 && b[e - 1].is_ascii_whitespace() {
        e -= 1;
    }
    let mut s = e;
    while s > 0 {
        let c = b[s - 1];
        if c.is_ascii_alphanumeric() || c == b'_' || c == b'$' {
            s -= 1;
        } else {
            break;
        }
    }
    if s == e {
        return Err(());
    }
    if s > 0 {
        let p = b[s - 1];
        if p.is_ascii_alphanumeric() || p == b'_' || p == b'$' || p == b'.' {
            return Err(());
        }
    }
    Ok((s, sql[s..e].to_string(), &sql[open + 1..close]))
}

/// 反向括号配对（字符串感知；引号成对出现，反向 toggle 与正向等价）。
fn matching_paren_rev(s: &str, close: usize) -> Option<usize> {
    let b = s.as_bytes();
    if b.get(close) != Some(&b')') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_sq = false;
    let mut in_dq = false;
    let mut i = close as isize;
    while i >= 0 {
        let c = b[i as usize];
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
                b')' => depth += 1,
                b'(' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i as usize);
                    }
                }
                _ => {}
            }
        }
        i -= 1;
    }
    None
}

/// 引号跳跃（''/""/反引号，成对引号转义容忍），返回闭引号之后的位置。
fn skip_quoted(s: &str, start: usize, q: u8) -> usize {
    let b = s.as_bytes();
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

fn skip_line_comment(b: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < b.len() && b[i] != b'\n' {
        i += 1;
    }
    i
}

/// 块注释跳跃（PG 语义支持嵌套 /* /* */ */），返回 */ 之后位置。
fn skip_block_comment(s: &str, start: usize) -> usize {
    let b = s.as_bytes();
    let mut i = start + 2;
    let mut depth = 1i32;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            depth += 1;
            i += 2;
        } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
            depth -= 1;
            i += 2;
            if depth == 0 {
                return i;
            }
        } else {
            i += 1;
        }
    }
    b.len()
}

fn is_word_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$'
}

#[cfg(test)]
mod tests {
    use super::rewrite_frame_exclude;

    fn upper(s: &str) -> String {
        s.to_ascii_uppercase()
    }

    #[test]
    fn no_exclude_untouched() {
        let sql = "SELECT sum(x) OVER (ORDER BY d) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn no_others_stripped_any_units() {
        // NO OTHERS = 默认语义：剥段免费，ROWS 帧合法保留，聚合无关
        let out = rewrite_frame_exclude(
            "SELECT row_number() OVER (ORDER BY d ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE NO OTHERS) FROM t",
        );
        let u = upper(&out);
        assert!(!u.contains("EXCLUDE"), "{out}");
        assert!(u.contains("ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING"), "{out}");
        assert!(u.contains("ROW_NUMBER() OVER"), "{out}");
        // 精确形状锁：不得产出 `OVER OVER` 双词（span 必须含 OVER 词起点）
        assert_eq!(
            out,
            "SELECT row_number() OVER (ORDER BY d ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING) FROM t"
        );
    }

    #[test]
    fn exclude_current_row_default_frame() {
        let out = rewrite_frame_exclude(
            "SELECT sum(v) OVER (PARTITION BY g ORDER BY d EXCLUDE CURRENT ROW) FROM t",
        );
        let u = upper(&out);
        assert!(!u.contains("EXCLUDE"), "{out}");
        // F = 缺省帧原样；S = ROWS CURRENT ROW..CURRENT ROW
        assert!(u.contains("SUM(V) OVER (PARTITION BY G ORDER BY D)"), "{out}");
        assert!(u.contains("ROWS BETWEEN CURRENT ROW AND CURRENT ROW"), "{out}");
        assert!(u.contains("CASE WHEN"), "{out}");
    }

    #[test]
    fn exclude_group_range_frame() {
        let out = rewrite_frame_exclude(
            "SELECT sum(v) OVER (ORDER BY d RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW EXCLUDE GROUP) FROM t",
        );
        let u = upper(&out);
        assert!(!u.contains("EXCLUDE"), "{out}");
        // F − P：SUM 路径下 F/P 在 cnt 守卫和差分和各出现一次（计数=2）
        assert!(u.matches("RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW").count() == 2, "{out}");
        assert!(u.matches("RANGE BETWEEN CURRENT ROW AND CURRENT ROW").count() == 2, "{out}");
        assert!(!u.contains("ROWS BETWEEN"), "{out}");
    }

    #[test]
    fn exclude_ties_three_windows() {
        let out = rewrite_frame_exclude(
            "SELECT count(v) OVER (ORDER BY d EXCLUDE TIES) FROM t",
        );
        let u = upper(&out);
        assert!(!u.contains("EXCLUDE"), "{out}");
        // TIES = F − P + S：COUNT 路径三窗口各恰一次
        assert!(u.matches("RANGE BETWEEN CURRENT ROW AND CURRENT ROW").count() == 1, "{out}");
        assert!(u.matches("ROWS BETWEEN CURRENT ROW AND CURRENT ROW").count() == 1, "{out}");
        let expected = "((COUNT(V) OVER (ORDER BY D)) - (COUNT(V) OVER (ORDER BY D RANGE BETWEEN CURRENT ROW AND CURRENT ROW))) + (COUNT(V) OVER (ORDER BY D ROWS BETWEEN CURRENT ROW AND CURRENT ROW))";
        assert!(u.contains(expected), "{out}");
    }

    #[test]
    fn avg_group_float_guard() {
        let out = rewrite_frame_exclude("SELECT avg(v) OVER (ORDER BY d EXCLUDE GROUP) FROM t");
        let u = upper(&out);
        assert!(!u.contains("EXCLUDE"), "{out}");
        assert!(u.contains("* 1.0 /"), "{out}"); // DF 整数截断除强制升 Float64
        assert!(u.contains("CASE WHEN"), "{out}");
        assert!(u.contains("COALESCE("), "{out}"); // NULL 毒化防护
    }

    #[test]
    fn count_star_current_row() {
        let out =
            rewrite_frame_exclude("SELECT count(*) OVER (ORDER BY d EXCLUDE CURRENT ROW) FROM t");
        let u = upper(&out);
        assert!(!u.contains("EXCLUDE"), "{out}");
        let expected = "(COUNT(*) OVER (ORDER BY D)) - (COUNT(*) OVER (ORDER BY D ROWS BETWEEN CURRENT ROW AND CURRENT ROW))";
        assert!(u.contains(expected), "{out}");
    }

    #[test]
    fn rows_frame_honest_reject() {
        let sql = "SELECT sum(v) OVER (ORDER BY d ROWS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE GROUP) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn non_diff_aggregate_reject() {
        let sql = "SELECT lag(v) OVER (ORDER BY d EXCLUDE GROUP) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn min_reject() {
        let sql = "SELECT min(b) OVER (ORDER BY d EXCLUDE CURRENT ROW) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn following_start_reject() {
        let sql = "SELECT sum(v) OVER (ORDER BY d RANGE BETWEEN 1 FOLLOWING AND 3 FOLLOWING EXCLUDE GROUP) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn preceding_end_reject() {
        let sql = "SELECT sum(v) OVER (ORDER BY d RANGE BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING EXCLUDE CURRENT ROW) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn distinct_reject() {
        let sql = "SELECT sum(DISTINCT v) OVER (ORDER BY d EXCLUDE GROUP) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn no_order_by_reject() {
        let sql = "SELECT sum(v) OVER (PARTITION BY g EXCLUDE GROUP) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn named_window_base_reject() {
        let sql = "SELECT sum(v) OVER (w EXCLUDE TIES) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn filter_reject() {
        let sql = "SELECT sum(v) FILTER (WHERE x > 0) OVER (ORDER BY d EXCLUDE GROUP) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn unpivot_and_select_exclude_untouched() {
        // 无 OVER 锚点：UNPIVOT EXCLUDE NULLS / DuckDB SELECT * EXCLUDE 不误伤
        let sqls = [
            "SELECT * FROM t UNPIVOT (v FOR c IN (a, b)) EXCLUDE NULLS",
            "SELECT * EXCLUDE (a, b) FROM t",
        ];
        for sql in sqls {
            assert_eq!(rewrite_frame_exclude(sql), sql);
        }
    }

    #[test]
    fn exclude_inside_string_literal_untouched() {
        let sql = "SELECT 'sum(v) OVER (ORDER BY d EXCLUDE GROUP)' FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn exclude_inside_comment_untouched() {
        let sql = "SELECT sum(v) OVER (ORDER BY d /* EXCLUDE TIES */) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn multiple_windows_both_rewritten() {
        let out = rewrite_frame_exclude(
            "SELECT sum(a) OVER (ORDER BY d EXCLUDE CURRENT ROW), count(b) OVER (PARTITION BY p ORDER BY d EXCLUDE GROUP) FROM t",
        );
        let u = upper(&out);
        assert!(!u.contains("EXCLUDE"), "{out}");
        // sum(a) 是 SUM/CURRENT ROW：S 窗口在守卫+差分两项（=2）；count(b) 是
        // COUNT/GROUP：P 窗口仅守卫一项（=1）
        assert!(u.matches("ROWS BETWEEN CURRENT ROW AND CURRENT ROW").count() == 2, "{out}");
        assert!(u.matches("RANGE BETWEEN CURRENT ROW AND CURRENT ROW").count() == 1, "{out}");
    }

    #[test]
    fn one_unsupported_whole_untouched() {
        let sql = "SELECT sum(a) OVER (ORDER BY d EXCLUDE CURRENT ROW), min(b) OVER (ORDER BY d EXCLUDE GROUP) FROM t";
        assert_eq!(rewrite_frame_exclude(sql), sql);
    }

    #[test]
    fn interval_bound_range_frame() {
        let out = rewrite_frame_exclude(
            "SELECT sum(v) OVER (ORDER BY d RANGE BETWEEN INTERVAL '1 day' PRECEDING AND CURRENT ROW EXCLUDE GROUP) FROM t",
        );
        let u = upper(&out);
        assert!(!u.contains("EXCLUDE"), "{out}");
        assert!(u.contains("INTERVAL '1 DAY' PRECEDING"), "{out}"); // F 逐字保留
    }

    #[test]
    fn groups_frame_ties() {
        let out = rewrite_frame_exclude(
            "SELECT sum(v) OVER (ORDER BY d GROUPS BETWEEN 1 PRECEDING AND 1 FOLLOWING EXCLUDE TIES) FROM t",
        );
        let u = upper(&out);
        assert!(!u.contains("EXCLUDE"), "{out}");
        assert!(u.contains("GROUPS BETWEEN 1 PRECEDING AND 1 FOLLOWING"), "{out}");
        // SUM/TIES：P 与 S 各在守卫和差分两项出现（计数=2）
        assert!(u.matches("RANGE BETWEEN CURRENT ROW AND CURRENT ROW").count() == 2, "{out}");
        assert!(u.matches("ROWS BETWEEN CURRENT ROW AND CURRENT ROW").count() == 2, "{out}");
    }

    #[test]
    fn idempotent() {
        let sql = "SELECT sum(v) OVER (ORDER BY d EXCLUDE TIES) FROM t";
        let once = rewrite_frame_exclude(sql);
        assert_eq!(rewrite_frame_exclude(&once), once);
    }

    /// 多字节 token 不 panic（2026-10-15 fuzz 崩溃固化）：字节循环里
    /// `(b as char).is_whitespace()` 把 UTF-8 续字节（Latin-1 映射 U+0085/
    /// U+00A0 恰为空白）误判为空白 → 索引停在字符中间 → `s[start..i]`
    /// 切片 char-boundary panic（sql_parse_fuzz crash 9f489434："end byte
    /// index 41 is not a char boundary"）。修法=空白判定统一 ASCII 语义
    /// （7 处 is_ascii_whitespace）；本测锚多字节 token 原样穿透整链
    /// （OVER 定位→帧分析→EXCLUDE 改写→诚实拒绝路径）不崩。
    #[test]
    fn multibyte_token_no_char_boundary_panic() {
        // 楗 = E6 A6 94：A6 是 U+00A0(NBSP) 的 Latin-1 误判源
        let sql = "SELECT sum(楗) OVER (ORDER BY d EXCLUDE TIES) FROM t";
        let out = rewrite_frame_exclude(sql);
        assert!(out.contains('楗'), "多字节 token 应原样保留：{out}");
        // 纯多字节无 OVER：tokenize 路径也不崩、原样返回
        assert_eq!(rewrite_frame_exclude("SELECT 楗 FROM t"), "SELECT 楗 FROM t");
    }

    /// sql_parse_fuzz crash 9f489434 原样回放（确定性替代 cargo fuzz 链路，
    /// 本机 LLVM AC 编译错阻断回放时的验证口）：27 字节括号流原字节喂入
    /// rewrite_frame_exclude 整链，修前在帧分析词法回扫处 char-boundary
    /// panic（"end byte index 41 is not a char boundary"），修后必须正常返回。
    #[test]
    fn crash_9f489434_replay_no_panic() {
        let bytes: &[u8] = &[
            0x0a, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x0a, 0x28, 0x28, 0x28,
            0x28, 0x28, 0x28, 0x28, 0x28, 0x28, 0x68, 0x28, 0x28, 0x28, 0x28, 0x28, 0x28,
            0x6d,
        ];
        let s = std::str::from_utf8(bytes).expect("artifact 应为合法 UTF-8");
        let _ = rewrite_frame_exclude(s); // 只要不 panic 即可
    }
}
