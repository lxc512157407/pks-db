//! MySQL 方言文本改写（BATCH-140 对拍缺口清偿位）。
//!
//! mywire 前端专属——pgwire/embedded 不经过这里，改写不具全局副作用。
//! 挂点：`exec::execute()` 入口（session_gateway 之后、路由之前），下游
//! router 快路径与 DataFusion 回落两路都拿到改写后的 SQL。
//!
//! 已收录：
//! - `length(x)` → `octet_length(x)`（缺口 #2：MySQL LENGTH=**字节**数，
//!   DF 内置 length=字符数；OCTET_LENGTH 字节口径 DF 原生在，实测
//!   `OCTET_LENGTH('中文')=6 / CHAR_LENGTH('中文')=2` 双对。PG 侧 length
//!   保持字符语义不动——双前端同 SQL 双语义，恰是文本桥存在的理由）
//!
//! 待收录（BATCH-140 分类账）：DIV 运算符、比较链拆解、字符串隐转。
//!
//! 实现注意：透传一律按**字节区间**搬运（`&sql[range]`），禁止逐字节
//! `push(c as char)`——UTF-8 多字节会被拆成 Latin-1 垃圾（首版实测
//! '中文' → 'ä¸æ'，单测抓出）。

/// 词法安全改写：字符串字面量与注释外的 `length` 函数名 → `octet_length`。
///
/// 扫描规则：单引号串/双引号串/反引号标识符/`--` 行注释/`#` 行注释/
/// `/* */` 块注释原样透传；其余区域命中词边界完整的 `length` 且后随
/// （跳空白）`(` 才改写——避免误改 `data_length` 等含 length 的标识符
/// 与列名。
pub(crate) fn rewrite_length_to_octet(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 16);
    let mut i = 0usize;
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    while i < b.len() {
        let c = b[i];
        // 串/注释透传区（字节区间搬运）
        if c == b'\'' || c == b'"' || c == b'`' {
            let quote = c;
            let start = i;
            i += 1;
            while i < b.len() {
                if b[i] == quote {
                    // MySQL 反斜杠转义（'a\'b' 中 \' 是转义非闭合）
                    if quote != b'`' && i > 0 && b[i - 1] == b'\\' {
                        i += 1;
                        continue;
                    }
                    i += 1;
                    break;
                }
                if quote != b'`' && b[i] == b'\\' && i + 1 < b.len() {
                    i += 2;
                    continue;
                }
                i += 1;
            }
            out.push_str(&sql[start..i.min(b.len())]);
            continue;
        }
        if c == b'-' && i + 1 < b.len() && b[i + 1] == b'-' {
            let start = i;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        if c == b'#' {
            let start = i;
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        if c == b'/' && i + 1 < b.len() && b[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < b.len() {
                i += 2;
            }
            out.push_str(&sql[start..i]);
            continue;
        }
        // 词区：扫整词（ASCII 词法，与 UTF-8 多字节天然不冲突）
        if is_word(c) {
            let start = i;
            while i < b.len() && is_word(b[i]) {
                i += 1;
            }
            let word = &sql[start..i];
            // 大小写不敏感（MySQL 函数名任意大小写）+ 后随可选空白 + (
            if word.eq_ignore_ascii_case("length") {
                let mut j = i;
                while j < b.len() && (b[j] as char).is_ascii_whitespace() {
                    j += 1;
                }
                if j < b.len() && b[j] == b'(' {
                    out.push_str("octet_length");
                    continue;
                }
            }
            out.push_str(word);
            continue;
        }
        // 非词单字节符号：ASCII 符号直接 push；多字节首字节走区间搬运
        if c.is_ascii() {
            out.push(c as char);
            i += 1;
        } else {
            let start = i;
            while i < b.len() && !b[i].is_ascii() {
                i += 1;
            }
            // 连续多字节段一次搬运（含夹杂的 ASCII 也安全——按段推进）
            out.push_str(&sql[start..i]);
        }
    }
    out
}

// ── 相邻字符串字面量拼接（缺口 #3）────────────────────────────────────
// MySQL：'ab' 'cd' == 'abcd'（相邻字面量直接拼接；PG 同语义但 DF 只取首段
// 静默丢弃余段——pks 实测 `'x' 'y'` → x）。规则：引号区扫描时，若闭合
// 引号后（跳空白/注释）紧跟另一引号开启且两端引号同型 → 合并内容继续扫。

/// 词法扫描：单引号串按引号体收集，紧邻同型串合并为单串。
/// 仅处理单引号（双引号在 MySQL 是标识符语义，PG 才是串——不动）。
pub(crate) fn rewrite_adjacent_string_literals(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\'' {
            // 收集本串 + 所有紧邻同型串（间隔只允许空白）。
            // 引号体按字节区间搬运（多字节 UTF-8 不能逐字节 push——会拆成
            // Latin-1；full_pipeline 单测实测抓出）
            let mut segments: Vec<&str> = vec![];
            i += 1;
            loop {
                let body_start = i;
                while i < b.len() {
                    if b[i] == b'\\' && i + 1 < b.len() {
                        i += 2;
                        continue;
                    }
                    if b[i] == b'\'' {
                        if i + 1 < b.len() && b[i + 1] == b'\'' {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
                segments.push(&sql[body_start..i]);
                if i < b.len() && b[i] == b'\'' {
                    i += 1; // 闭合引号
                }
                // 看闭合后：可选空白 + 同型引号开启 → 拼接继续
                let mut j = i;
                while j < b.len() && (b[j] as char).is_ascii_whitespace() {
                    j += 1;
                }
                if j < b.len() && b[j] == b'\'' {
                    i = j + 1;
                    continue;
                }
                break;
            }
            out.push('\'');
            out.push_str(&segments.join(""));
            out.push('\'');
            continue;
        }
        // 其余字节透传（多字节安全：非 ASCII 连续段一次搬运）
        if b[i].is_ascii() {
            out.push(b[i] as char);
            i += 1;
        } else {
            let start = i;
            while i < b.len() && !b[i].is_ascii() {
                i += 1;
            }
            out.push_str(&sql[start..i]);
        }
    }
    out
}

// ── EXTRACT(unit FROM x) → unit(x)（缺口 #7）──────────────────────────
// DF 侧 EXTRACT 无原生承载（报 Invalid function read_csv——改写器把
// EXTRACT 当表函数误处理）。MySQL 单函数 YEAR/MONTH/DAY 已注册，改写
// 为函数调用形即通。仅收编三单件（HOUR/MINUTE/SECOND 待面）。

/// 文本级改写 `EXTRACT(YEAR|MONTH|DAY FROM expr)` → `YEAR(expr)` 等。
/// 串/注释透传与词边界同 rewrite_length_to_octet 的扫描纪律。
pub(crate) fn rewrite_extract_to_fn(sql: &str) -> String {
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0usize;
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    while i < b.len() {
        if is_word(b[i]) {
            let start = i;
            while i < b.len() && is_word(b[i]) {
                i += 1;
            }
            let word = &sql[start..i];
            if word.eq_ignore_ascii_case("extract") {
                // 前瞻：( UNIT FROM expr )——UNIT 是词，FROM 后到匹配 ) 
                let mut j = i;
                while j < b.len() && (b[j] as char).is_ascii_whitespace() {
                    j += 1;
                }
                if j < b.len() && b[j] == b'(' {
                    let mut k = j + 1;
                    while k < b.len() && (b[k] as char).is_ascii_whitespace() {
                        k += 1;
                    }
                    let u0 = k;
                    while k < b.len() && is_word(b[k]) {
                        k += 1;
                    }
                    let unit = &sql[u0..k];
                    let upper_unit = unit.to_ascii_uppercase();
                    if matches!(upper_unit.as_str(), "YEAR" | "MONTH" | "DAY") {
                        let mut m = k;
                        while m < b.len() && (b[m] as char).is_ascii_whitespace() {
                            m += 1;
                        }
                        if sql[m..].len() >= 4
                            && sql[m..m + 4].eq_ignore_ascii_case("FROM")
                        {
                            m += 4;
                            // expr 到平衡的 )（深度计数，串区透传）
                            let e0 = m;
                            let mut depth = 1i32;
                            let mut p = m;
                            while p < b.len() {
                                match b[p] {
                                    b'\'' | b'"' | b'`' => {
                                        let q = b[p];
                                        p += 1;
                                        while p < b.len() {
                                            if b[p] == b'\\' && q != b'`' {
                                                p += 2;
                                                continue;
                                            }
                                            if b[p] == q {
                                                p += 1;
                                                break;
                                            }
                                            p += 1;
                                        }
                                        continue; // 串区已推进——循环尾 p+=1 会吞掉串后的 )
                                    }
                                    b'(' => depth += 1,
                                    b')' => {
                                        depth -= 1;
                                        if depth == 0 {
                                            break;
                                        }
                                    }
                                    _ => {}
                                }
                                p += 1;
                            }
                            if depth == 0 {
                                let expr = sql[e0..p].trim();
                                out.push_str(&upper_unit);
                                out.push('(');
                                out.push_str(expr);
                                out.push(')');
                                i = p + 1;
                                continue;
                            }
                        }
                    }
                }
            }
            out.push_str(word);
            continue;
        }
        if b[i].is_ascii() {
            out.push(b[i] as char);
            i += 1;
        } else {
            let start = i;
            while i < b.len() && !b[i].is_ascii() {
                i += 1;
            }
            out.push_str(&sql[start..i]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::rewrite_length_to_octet as rw;

    #[test]
    fn length_fn_rewritten() {
        assert_eq!(rw("SELECT LENGTH('中文')"), "SELECT octet_length('中文')");
        assert_eq!(rw("select length(a) from t"), "select octet_length(a) from t");
        assert_eq!(rw("LENGTH ( x )"), "octet_length ( x )");
        // UTF-8 整体保真（首版逐字节 push 把多字节拆成 Latin-1——回归锚）
        assert_eq!(rw("SELECT '中文'"), "SELECT '中文'");
        assert_eq!(rw("中 length(中)"), "中 octet_length(中)");
    }

    #[test]
    fn non_fn_length_untouched() {
        // 列名/复合标识符含 length 但非函数调用
        assert_eq!(rw("SELECT data_length FROM t"), "SELECT data_length FROM t");
        assert_eq!(rw("SELECT t.length FROM t"), "SELECT t.length FROM t");
        // 字符串/注释里的 length 原样
        assert_eq!(rw("SELECT 'length(x)'"), "SELECT 'length(x)'");
        assert_eq!(rw("SELECT 1 -- length(1)\n"), "SELECT 1 -- length(1)\n");
        assert_eq!(rw("SELECT /* length(1) */ 2"), "SELECT /* length(1) */ 2");
        // 反引号标识符
        assert_eq!(rw("SELECT `length` FROM t"), "SELECT `length` FROM t");
        // 转义引号内的
        assert_eq!(rw("SELECT 'a\\'length('"), "SELECT 'a\\'length('");
    }


    // ── BATCH-142 四新规则 ──

    #[test]
    fn adjacent_literals_merged() {
        assert_eq!(super::rewrite_adjacent_string_literals("'x' 'y'"), "'xy'");
        assert_eq!(
            super::rewrite_adjacent_string_literals("SELECT 'a'  'b', 'c'"),
            "SELECT 'ab', 'c'"
        );
        // 转义/双引号不动
        assert_eq!(super::rewrite_adjacent_string_literals("'a\''b'"), "'a\''b'");
        assert_eq!(super::rewrite_adjacent_string_literals("\"x\" \"y\""), "\"x\" \"y\"");
    }

    #[test]
    fn extract_rewritten() {
        assert_eq!(
            super::rewrite_extract_to_fn("SELECT EXTRACT(YEAR FROM '2026-05-06')"),
            "SELECT YEAR('2026-05-06')"
        );
        assert_eq!(
            super::rewrite_extract_to_fn("select extract(month from d) from t"),
            "select MONTH(d) from t"
        );
        // 非收编 unit 不动
        assert_eq!(
            super::rewrite_extract_to_fn("SELECT EXTRACT(HOUR FROM t)"),
            "SELECT EXTRACT(HOUR FROM t)"
        );
    }

    #[test]
    fn div_rewritten() {
        assert_eq!(super::rewrite_div_operator("SELECT 10 DIV 3"), "SELECT TRUNCATE(10 / 3, 0)");
        assert_eq!(
            super::rewrite_div_operator("select a div b from t"),
            "select TRUNCATE(a / b, 0) from t"
        );
        // 标识符含 div 不误伤
        assert_eq!(super::rewrite_div_operator("SELECT division"), "SELECT division");
    }

    #[test]
    fn comparison_chain_rewritten() {
        assert_eq!(
            super::rewrite_comparison_chain("SELECT 1<2<3"),
            "SELECT CAST((1<2) AS INTEGER) < 3"
        );
        // 单比较不动
        assert_eq!(super::rewrite_comparison_chain("SELECT 1<2"), "SELECT 1<2");
    }

    #[test]
    fn string_numeric_coercion() {
        assert_eq!(
            super::rewrite_string_numeric_coercion("SELECT '5'+'4'"),
            "SELECT COALESCE(TRY_CAST('5' AS DOUBLE),0)+COALESCE(TRY_CAST('4' AS DOUBLE),0)"
        );
        // 串 op 数值字面量（右单侧）
        assert_eq!(
            super::rewrite_string_numeric_coercion("SELECT '5'=5"),
            "SELECT COALESCE(TRY_CAST('5' AS DOUBLE),0)=5"
        );
        // 串+串比较（字典序）不改
        assert_eq!(super::rewrite_string_numeric_coercion("SELECT 'a'<'b'"), "SELECT 'a'<'b'");
        // 字符串拼接里的串不动（无操作符上下文）
        assert_eq!(super::rewrite_string_numeric_coercion("SELECT CONCAT('a','b')"), "SELECT CONCAT('a','b')");
    }

    #[test]
    fn full_pipeline() {
        assert_eq!(
            super::rewrite_mysql_dialect("SELECT 10 DIV 3, LENGTH('中文')"),
            "SELECT TRUNCATE(10 / 3, 0), octet_length('中文')"
        );
    }

}


// ── DIV 与比较链（缺口 #5/#6）────────────────────────────────────────
// 两规则共用"操作数边界"：给定 token 序列中的位置，向前/向后找完整操作数
// （字面量/标识符/括号组/函数调用/一元前缀），用于括号化包裹。

/// 操作数前界：从 pos（操作符首字节）回溯，跳空白后——
/// `)` 向左配对；标识符/字面量向后吞词；串/反引号整体；`.`（限定名）；
/// 一元 -/+ 只在"操作符后"位置有效（比较链左操作数是上一级结果——
/// 我们处理的是**裸链**形态 a op b op c：第二个 op 前必然是 b（词/组），
/// 不递归处理嵌套表达式里的链——嵌套形态（f(a<b<c)）在 token 化时
/// 由括号组自然包含，不进本层）。
fn operand_left(sql: &str, pos: usize) -> Option<usize> {
    let b = sql.as_bytes();
    let mut j = pos;
    while j > 0 && (b[j - 1] as char).is_ascii_whitespace() {
        j -= 1;
    }
    if j == 0 {
        return None;
    }
    match b[j - 1] {
        b')' => {
            let mut depth = 0i32;
            let mut k = j;
            while k > 0 {
                k -= 1;
                match b[k] {
                    b')' => depth += 1,
                    b'(' => {
                        depth -= 1;
                        if depth == 0 {
                            // 函数调用形 word( …——再吞前置词
                            let mut m = k;
                            while m > 0 && (b[m - 1].is_ascii_alphanumeric() || b[m - 1] == b'_') {
                                m -= 1;
                            }
                            return Some(m);
                        }
                    }
                    b'\'' | b'`' | b'"' => {}
                    _ => {}
                }
            }
            None
        }
        b'\'' | b'`' | b'"' => {
            let q = b[j - 1];
            let mut k = j - 1;
            while k > 0 {
                k -= 1;
                if b[k] == q && !(q != b'`' && k > 0 && b[k - 1] == b'\\') {
                    return Some(k);
                }
            }
            None
        }
        c if c.is_ascii_alphanumeric() || c == b'_' => {
            let mut k = j;
            while k > 0 && (b[k - 1].is_ascii_alphanumeric() || b[k - 1] == b'_') {
                k -= 1;
            }
            Some(k)
        }
        _ => None,
    }
}

/// 操作数右界：从 op 右侧起（跳空白），吞一个完整操作数。
/// 返回 (start, end)：字面量/标识符（含 `t.col` 点缀）/括号组/函数调用/
/// 串；一元 -/+ 前缀吞。
fn operand_right(sql: &str, pos: usize) -> Option<(usize, usize)> {
    let b = sql.as_bytes();
    let mut j = pos;
    while j < b.len() && (b[j] as char).is_ascii_whitespace() {
        j += 1;
    }
    if j >= b.len() {
        return None;
    }
    let start = j;
    // 一元前缀
    if b[j] == b'-' || b[j] == b'+' {
        j += 1;
        while j < b.len() && (b[j] as char).is_ascii_whitespace() {
            j += 1;
        }
    }
    if j >= b.len() {
        return None;
    }
    if b[j] == b'(' {
        let mut depth = 0i32;
        while j < b.len() {
            match b[j] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        j += 1;
                        break;
                    }
                }
                b'\'' | b'"' | b'`' => {
                    let q = b[j];
                    j += 1;
                    while j < b.len() {
                        if b[j] == b'\\' && q != b'`' {
                            j += 2;
                            continue;
                        }
                        if b[j] == q {
                            j += 1;
                            break;
                        }
                        j += 1;
                    }
                }
                _ => {}
            }
            j += 1;
        }
        return Some((start, j));
    }
    if b[j] == b'\'' || b[j] == b'"' || b[j] == b'`' {
        let q = b[j];
        j += 1;
        while j < b.len() {
            if b[j] == b'\\' && q != b'`' {
                j += 2;
                continue;
            }
            if b[j] == q {
                j += 1;
                break;
            }
            j += 1;
        }
        return Some((start, j));
    }
    if b[j].is_ascii_alphanumeric() || b[j] == b'_' {
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
            j += 1;
        }
        // 数字字面量 1.5 / 1e-3：吞 . e E 与符号
        if j < b.len() && b[j] == b'.' && j + 1 < b.len() && b[j + 1].is_ascii_digit() {
            j += 1;
            while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                j += 1;
            }
        }
        // 函数调用 word( → 括号组
        let mut k = j;
        while k < b.len() && (b[k] as char).is_ascii_whitespace() {
            k += 1;
        }
        if k < b.len() && b[k] == b'(' {
            let (s2, e2) = operand_right(sql, k)?;
            return Some((start, e2.max(j)));
        }
        return Some((start, j));
    }
    None
}

/// `a DIV b` → `TRUNCATE(a / b, 0)`（MySQL DIV 朝零截断；TRUNCATE UDF
/// 实测 `-7/2 → -3` 对齐）。左优先级处理：`a DIV b DIV c` 从左到右逐层
/// 括号化（TRUNCATE 嵌套即左结合语义）。
pub(crate) fn rewrite_div_operator(sql: &str) -> String {
    let b = sql.as_bytes();
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut work = sql.to_string();
    // 循环扫描：找到首个词边界 DIV（非串非注释区）即改写，重建串后重来
    // （位置全失效——简单正确优先，SQL 短语句性能无虞）
    loop {
        let wb = work.as_bytes();
        let mut i = 0usize;
        let mut replaced = false;
        while i < wb.len() {
            let c = wb[i];
            if c == b'\'' || c == b'"' || c == b'`' {
                let q = c;
                i += 1;
                while i < wb.len() {
                    if wb[i] == b'\\' && q != b'`' {
                        i += 2;
                        continue;
                    }
                    if wb[i] == q {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            if c == b'-' && i + 1 < wb.len() && wb[i + 1] == b'-' {
                while i < wb.len() && wb[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            if is_word(c) {
                let start = i;
                while i < wb.len() && is_word(wb[i]) {
                    i += 1;
                }
                let word = &work[start..i];
                if word.eq_ignore_ascii_case("div")
                    && (start == 0 || !is_word(wb[start - 1]))
                {
                    if let (Some(l), Some((rs, re))) =
                        (operand_left(&work, start), operand_right(&work, i))
                    {
                        let lhs = work[l..start].trim();
                        let rhs = work[rs..re].trim();
                        // 左侧再嵌 DIV（左结合已在上一轮处理为 TRUNCATE）
                        let new_expr =
                            format!("TRUNCATE({lhs} / {rhs}, 0)");
                        work = format!("{}{}{}", &work[..l], new_expr, &work[re..]);
                        replaced = true;
                        break;
                    }
                }
                continue;
            }
            i += 1;
        }
        if !replaced {
            return work;
        }
    }
}

/// 比较链 `a<b<c` → `CAST((a<b) AS INTEGER)<c`（MySQL 布尔当 1/0 续比）。
/// 只处理**第二个**比较操作符：把其左侧"已完成的第一级比较"括号化。
/// 串/注释透传；< > <= >= 同规则；<<>> 位移（DF 无）不在此层。
pub(crate) fn rewrite_comparison_chain(sql: &str) -> String {
    let b = sql.as_bytes();
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut work = sql.to_string();
    loop {
        let wb = work.as_bytes();
        let mut i = 0usize;
        let mut replaced = false;
        while i < wb.len() {
            let c = wb[i];
            if c == b'\'' || c == b'"' || c == b'`' {
                let q = c;
                i += 1;
                while i < wb.len() {
                    if wb[i] == b'\\' && q != b'`' {
                        i += 2;
                        continue;
                    }
                    if wb[i] == q {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            if c == b'-' && i + 1 < wb.len() && wb[i + 1] == b'-' {
                while i < wb.len() && wb[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            // 比较操作符（单/双字符）
            let is_cmp = |j: usize| -> Option<(usize, &'static str)> {
                match wb[j] {
                    b'<' => {
                        if j + 1 < wb.len() && wb[j + 1] == b'=' {
                            Some((2, "<="))
                        } else if j + 1 < wb.len() && wb[j + 1] == b'>' {
                            None // <> 是不等号，不是链
                        } else if j + 1 < wb.len() && wb[j + 1] == b'<' {
                            None // << 位移
                        } else {
                            Some((1, "<"))
                        }
                    }
                    b'>' => {
                        if j + 1 < wb.len() && wb[j + 1] == b'=' {
                            Some((2, ">="))
                        } else if j + 1 < wb.len() && wb[j + 1] == b'>' {
                            None // >> 位移
                        } else {
                            Some((1, ">"))
                        }
                    }
                    _ => None,
                }
            };
            if c == b'<' || c == b'>' {
                if let Some((olen, _)) = is_cmp(i) {
                    // 判定是否"第二个"：左侧操作数的左端再往左是否还是比较
                    // 操作符——即 operand_left 的左邻。简化判定：回溯跳过
                    // 本操作符的左操作数后，前一个非空白字符是 < > 之一
                    // （且非 <> 组合）则视为链中。
                    let Some(l) = operand_left(&work, i) else {
                        i += olen;
                        continue;
                    };
                    // 找左操作数左边的比较符
                    let mut m = l;
                    while m > 0 && (wb[m - 1] as char).is_ascii_whitespace() {
                        m -= 1;
                    }
                    let chain_head = m > 0
                        && (wb[m - 1] == b'<' || wb[m - 1] == b'>')
                        && !(m >= 2 && wb[m - 2] == b'<')  // << 位移尾
                        && !(m >= 2 && wb[m - 2] == b'>' && wb[m - 1] == b'>');
                    if chain_head {
                        // 链头操作符完整宽度（<=/>= 各吞 2）
                        let mut hw = 1;
                        if m >= 2 && wb[m - 2] == b'=' {
                            hw = 2;
                        }
                        let op_start = m - hw;
                        // 链头的左操作数（比较符前方的完整操作数）——
                        // operand_left 从操作符**首字节**回溯
                        let Some(l0) = operand_left(&work, op_start) else {
                            i += olen;
                            continue;
                        };
                        let Some((rs, re)) = operand_right(&work, i + olen) else {
                            i += olen;
                            continue;
                        };
                        // 第一级比较 = 链头左操作数 + 链头操作符 + 第二操作数
                        let first = work[l0..i].trim();
                        let rhs = work[rs..re].trim();
                        let op_str = &work[i..i + olen];
                        let new_expr =
                            format!("CAST(({first}) AS INTEGER) {op_str} {rhs}");
                        work = format!("{}{}{}", &work[..l0], new_expr, &work[re..]);
                        replaced = true;
                        break;
                    }
                    i += olen;
                    continue;
                }
                i += 1;
                continue;
            }
            if is_word(c) {
                while i < wb.len() && is_word(wb[i]) {
                    i += 1;
                }
                continue;
            }
            i += 1;
        }
        if !replaced {
            return work;
        }
    }
}

/// mywire 方言改写总入口（exec::execute 调用）。
/// 顺序：字面量拼接 → EXTRACT → DIV → 比较链 → LENGTH（后两者产出
/// TRUNCATE/CAST/标识符，不与前两条的作用面冲突；LENGTH 放最后避免
/// 改写产物里再遇 length 词的二次判断噪声）。
pub(crate) fn rewrite_mysql_dialect(sql: &str) -> String {
    let s = rewrite_adjacent_string_literals(sql);
    let s = rewrite_extract_to_fn(&s);
    let s = rewrite_div_operator(&s);
    let s = rewrite_string_numeric_coercion(&s);
    let s = rewrite_comparison_chain(&s);
    rewrite_length_to_octet(&s)
}

// ── 字符串字面量数值化（缺口 #4——MySQL 隐转核心）──────────────────────
// `'5'+'4'`→9、`'5'=5`→1、`'abc'=0`：MySQL 对串参与算术/比较先数值化
// （前缀解析，非数值→0）。DF 拒收 Utf8±Int / Utf8=Int。
// 改写：算术(+ - * / %)与比较(= <> != < <= > >=)操作符任一侧为**串字面量**
// 时，该侧包 `COALESCE(TRY_CAST(x AS DOUBLE),0)`。
// 边界（诚实面）：仅处理串**字面量**——列参与（Utf8 列+数值）需 schema
// 感知的列级改写（BIT 桥同款 catalog 感知通道，另批）；串+串比较
// （'a'<'b' 字典序）**不改**——MySQL 字符串间比较仍是字典序。

/// 串字面量数值化改写（词法层，操作符驱动）。
pub(crate) fn rewrite_string_numeric_coercion(sql: &str) -> String {
    let mut work = sql.to_string();
    loop {
        let wb = work.as_bytes();
        let mut i = 0usize;
        let mut replaced = false;
        while i < wb.len() {
            let c = wb[i];
            // 串/反引号/双引号区透传
            if c == b'\'' || c == b'"' || c == b'`' {
                let q = c;
                i += 1;
                while i < wb.len() {
                    if wb[i] == b'\\' && q != b'`' {
                        i += 2;
                        continue;
                    }
                    if wb[i] == q {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                continue;
            }
            if c == b'-' && i + 1 < wb.len() && wb[i + 1] == b'-' {
                while i < wb.len() && wb[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            // 算术/比较操作符
            let (olen, is_arith): (usize, bool) = match c {
                b'+' | b'-' if i > 0 => (1, true), // 一元形态（行首/op 后）由侧判定拦
                b'*' | b'/' | b'%' => (1, true),
                b'=' => (1, false),
                b'<' => {
                    if i + 1 < wb.len() && wb[i + 1] == b'>' {
                        (2, false) // <>
                    } else if i + 1 < wb.len() && wb[i + 1] == b'=' {
                        (2, false)
                    } else if i + 1 < wb.len() && wb[i + 1] == b'<' {
                        i += 2;
                        continue; // << 位移不在此层
                    } else {
                        (1, false)
                    }
                }
                b'>' => {
                    if i + 1 < wb.len() && wb[i + 1] == b'=' {
                        (2, false)
                    } else if i + 1 < wb.len() && wb[i + 1] == b'>' {
                        i += 2;
                        continue;
                    } else {
                        (1, false)
                    }
                }
                b'!' if i + 1 < wb.len() && wb[i + 1] == b'=' => (2, false),
                _ => {
                    i += 1;
                    continue;
                }
            };
            // + - 的一元判定：前一非空白字符是操作符/行首/(/, → 一元，跳过
            if (c == b'+' || c == b'-') && is_arith {
                let mut m = i;
                while m > 0 && (wb[m - 1] as char).is_ascii_whitespace() {
                    m -= 1;
                }
                let prev_is_operand = m > 0
                    && (wb[m - 1].is_ascii_alphanumeric()
                        || wb[m - 1] == b'_'
                        || wb[m - 1] == b')'
                        || wb[m - 1] == b'\''
                        || wb[m - 1] == b'"'
                        || wb[m - 1] == b'`');
                if !prev_is_operand {
                    i += olen;
                    continue;
                }
            }
            // 任一侧串字面量 → 该侧包 CAST
            let try_side = |start: usize, end: usize| -> Option<String> {
                let seg = work[start..end].trim();
                if seg.starts_with('\'') {
                    Some(format!("COALESCE(TRY_CAST({} AS DOUBLE),0)", seg))
                } else {
                    None
                }
            };
            let _ = try_side;
            // 两侧形态：串+串 的比较是字典序（MySQL 同），不动；
            // 只有"串 vs 非串"或算术上下文中的串才数值化
            let left_is_str = operand_left(&work, i)
                .map(|l| work[l..i].trim().starts_with('\''))
                .unwrap_or(false);
            let right_is_str = operand_right(&work, i + olen)
                .map(|(rs, re)| work[rs..re].trim().starts_with('\''))
                .unwrap_or(false);
            if left_is_str && right_is_str && !is_arith {
                i += olen;
                continue;
            }
            // 左侧
            if left_is_str {
                let l = operand_left(&work, i).unwrap();
                let seg = work[l..i].trim();
                let newl = format!("COALESCE(TRY_CAST({} AS DOUBLE),0)", seg);
                work = format!("{}{}{}", &work[..l], newl, &work[i..]);
                replaced = true;
                break;
            }
            // 右侧
            if right_is_str {
                let (rs, re) = operand_right(&work, i + olen).unwrap();
                let seg = work[rs..re].trim();
                let newr = format!("COALESCE(TRY_CAST({} AS DOUBLE),0)", seg);
                work = format!("{}{}{}", &work[..rs], newr, &work[re..]);
                replaced = true;
                break;
            }
            i += olen;
        }
        if !replaced {
            return work;
        }
    }
}
