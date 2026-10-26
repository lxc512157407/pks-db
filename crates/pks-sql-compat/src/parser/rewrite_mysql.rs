//! MySQL 方言表达式改写 + XOR 布尔改写（自 parser.rs 1:1 下沉）。

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

use super::rewrite_partition::{matching_paren, split_top_level_commas};

/// DATE 字面量 + INTERVAL 类型提升转写（2026-09-08，DuckDB/PG 语义对齐）：
/// 标准/PG/DuckDB 语义下 `DATE + INTERVAL` 结果为 TIMESTAMP；DF 内核
/// Date32 + Interval 结果仍为 Date32——亚日 interval（SECOND/MINUTE/HOUR）
/// 的时间部分被静默丢弃（`DATE 'x' + INTERVAL '1' SECOND` 应为次日零点前
/// 一秒，实得 `x` 当日，interval_addition 语料 4 条实锤）。
/// 转写：`DATE '<yyyy-mm-dd>' ± INTERVAL` → `CAST(DATE '...' AS TIMESTAMP) ± INTERVAL`
/// ——先升型再做加法，Date64(Timestamp) + Interval 原生保留时间。
/// 只转写 DATE 字面量形态（保守：列引用类型未知不猜）；无 INTERVAL 关键字
/// 的 SQL 原样返回（零开销快路径）。
/// MySQL 方言表达式降级改写（BATCH-11 第二批，2026-09-21）。
///
/// 四类 MySQL 特有形态，DF planner 均拒收（文本级改写为等价标准形态）：
/// 1. 位串字面量 `b'1'`/`B'0'`（MySQL BIT 列语义）→ 普通字符串 `'1'`。
///    BIT 列已映射 String 存储（translator 11-🟠-2），字符串形态正好对齐；
///    DF 对 `b'1'` 报 Unsupported Value SingleQuotedByteStringLiteral
///    （mysql-mtr-10pct 语料 547 处）。
/// 2. `EXPLAIN FORMAT=TREE/JSON <stmt>`（MySQL/PG13 语法）→ 剥离 FORMAT=xxx
///    保留 `EXPLAIN <stmt>`（DF 只认裸 EXPLAIN；语料 141 处）。
///    `EXPLAIN ANALYZE FORMAT=TREE` 同理剥 FORMAT 段。
/// 3. `CAST(x AS DATETIME)` → `CAST(x AS TIMESTAMP)`（DF 类型表无 DATETIME
///    名；语料 82 处）。
/// 4. `UCASE(x)`/`LCASE(x)`（MySQL 别名）→ `UPPER(x)`/`LOWER(x)`。
///
/// 4. `UCASE(x)`/`LCASE(x)`（MySQL 别名）→ `UPPER(x)`/`LOWER(x)`。
/// 5. MySQL 双引号字符串字面量 `"1997-12-31 23:59:59"` → 单引号（BATCH-13
///    第四批）：MySQL 默认双引号是字符串（ANSI_QUOTES 未开），DF 按标准
///    SQL 解析为列标识符 → `Schema error: No field named "1997-..."`。
///    保守判定：仅当引号体含空格或冒号（不可能是真实列名）才转，保护
///    标准标识符用法（"my_col" 不动）；体内单引号按 SQL 标准翻倍转义。
///
/// 全部词边界感知（前边界=非字母数字/下划线），字符串字面量内部的
/// `TIME '...'` 字面量体的时间段截取（plan64 时钟三刀）。
///
/// PG 语义：`TIME '2020-05-26 13:30:25.575401'` = `13:30:25.575401`（日期
/// 段丢弃）。识别形态：`[日期部分][ T]HH:MM[:SS[.f]]`——空格或 T 分隔的
/// 前段含非时间段字符（`-`/年月日）即剥离；纯时间段（`13:30:25`）原样。
/// 无法识别时间段（无 `HH:MM` 形态）返回原文（下游诚实报错）。
fn extract_time_part(body: &str) -> &str {
    let t = body.trim();
    // 找最后一段 "HH:MM" 形态的边界：时间部分 = 从 HH 起（HH 是 1-2 位数字）
    if let Some(pos) = t.rfind(|c: char| c == ' ' || c == 'T' || c == 't') {
        let tail = t[pos + 1..].trim();
        if looks_like_time(tail) {
            return tail;
        }
    }
    // horology 批：紧凑 HHMMSS[.f] 时间体（含 T 前缀/尾部偏移已由 caller 的
    // normalize 面处理不了——此处按词法判：纯数字+可选小数点 = 时间体）
    let (hms, _frac) = match t.find('.') {
        Some(p) => (&t[..p], &t[p..]),
        None => (t, ""),
    };
    if (hms.len() == 6 || hms.len() == 4)
        && hms.bytes().all(|c| c.is_ascii_digit())
    {
        return t;
    }
    // 无分隔符：整体就是时间段？（`13:30:25`）或含日期前缀无分隔形态
    // （`2020-05-2613:30`——非法定样，原样交下游报错）
    t
}

/// 是否 `HH:MM[:SS[.ffffff]]` 形态（HH 1-2 位数字）。
fn looks_like_time(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    let mut digits = 0;
    while i < b.len() && b[i].is_ascii_digit() && digits < 2 {
        i += 1;
        digits += 1;
    }
    if digits == 0 || i >= b.len() || b[i] != b':' {
        return false;
    }
    let rest = &s[i + 1..];
    // MM[:SS[.f]] 或 MM 单独
    let mut j = 0;
    let mut md = 0;
    while j < rest.len() && rest.as_bytes()[j].is_ascii_digit() && md < 2 {
        j += 1;
        md += 1;
    }
    if md == 0 {
        return false;
    }
    let after = &rest[j..];
    after.is_empty()
        || after.starts_with(':')
        || (after.starts_with('.') && after.len() > 1)
}

/// MySQL `LIMIT offset, count` 逗号分页 → `LIMIT count OFFSET offset`
/// （BATCH-114，plan66 S4 探针实证）。
///
/// 语义（MySQL 口径）：`LIMIT o, c` ≡ `LIMIT c OFFSET o`。Generic/PG
/// 方言解析不认逗号形态——**静默丢整个 limit 子句 → 全表返回**（🔴 静默
/// 多数据；探针 `LIMIT 2,2` 返回 4/4 行实锤；mysql-mtr 语料 12 处被
/// 转换器登记为 `statement ok` 掩盖）。文本层改写（parse 前）：
/// 词边界匹配 `LIMIT <数字>, <数字>`（允许无空格 `LIMIT 0,20`），跳过
/// 单引号字符串体；非逗号形态（单 LIMIT / LIMIT..OFFSET）零扰动。
pub fn rewrite_mysql_limit_comma(sql: &str) -> String {
    if !sql.to_ascii_uppercase().contains("LIMIT") {
        return sql.to_string();
    }
    let bytes = sql.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(sql.len() + 8);
    let mut i = 0usize;
    while i < n {
        let ch = sql[i..].chars().next().unwrap();
        // 字符串字面量体跳过（含 '' 转义与反斜杠转义）。
        // BATCH-141 根修：字节区间搬运——同 rewrite_mysql_dialect_expressions
        // 的 Latin-1 宽化坑（LIMIT 门同族，多字节字面量同坏）。
        if ch == '\'' {
            let start = i;
            i += 1;
            while i < n {
                if bytes[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                let closed = bytes[i] == b'\'';
                i += 1;
                if closed {
                    break;
                }
            }
            out.push_str(&sql[start..i.min(n)]);
            continue;
        }
        // 词边界匹配 LIMIT
        let is_limit_at = |i: usize| -> bool {
            let rest = &sql[i..];
            rest.len() >= 5
                && rest[..5].eq_ignore_ascii_case("LIMIT")
                && (i == 0 || (!bytes[i - 1].is_ascii_alphanumeric() && bytes[i - 1] != b'_'))
                && rest.len() > 5
                && !rest[5..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        };
        if is_limit_at(i) {
            let mut j = i + 5;
            while j < n && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let off_start = j;
            while j < n && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let off_end = j;
            let mut k = off_end;
            while k < n && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if off_end > off_start && k < n && bytes[k] == b',' {
                k += 1;
                while k < n && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                let cnt_start = k;
                while k < n && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                let cnt_end = k;
                if cnt_end > cnt_start {
                    // LIMIT <offset>, <count> → LIMIT <count> OFFSET <offset>
                    let offset = &sql[off_start..off_end];
                    let count = &sql[cnt_start..cnt_end];
                    out.push_str("LIMIT ");
                    out.push_str(count);
                    out.push_str(" OFFSET ");
                    out.push_str(offset);
                    i = cnt_end;
                    continue;
                }
            }
            // 非逗号形态：拷贝到数字末尾（或 LIMIT+1），其余走正常扫描
            let copy_end = off_end.max(i + 5).min(n);
            out.push_str(&sql[i..copy_end]);
            i = copy_end;
            continue;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// `b'1'` 字样不误伤（扫描时跳过引号体）。快路径：不含任何目标关键字时零开销返回。
pub fn rewrite_mysql_dialect_expressions(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    // plan64 时钟三刀：`TIME '`（带空格，time.slt 语料原句形态）同入慢路径；
    // horology 批：`time with|without time zone '...'`（TIME 后跟 W 系词）
    // 也入慢路径——此前门只认 TIME+空格+引号，TZ 形态被快路径整句放行
    //（DBG 实证：TZ 语句从未进入慢路径，horology 批实锤）。
    if !upper.contains("B'")
        && !upper.contains("FORMAT=")
        && !upper.contains("DATETIME")
        && !upper.contains("UCASE(")
        && !upper.contains("LCASE(")
        && !upper.contains("TIME'")
        && !upper.contains("TIME '")
        && !upper.contains("TIME ZONE")
        && !sql.contains('"')
        && !upper.contains("XOR")
    {
        return sql.to_string();
    }
    // 写路径语句不参与 TIME'..' 改写（BATCH-28）：INSERT/UPDATE 的
    // TypedString 由 DSQP 常量提取按列 FieldType 转换（µs 已对齐），改写
    // 成 arrow_cast 反而把好路径降级进 DF。语料 14 条 Time64 错误全在
    // SELECT 比较面（range_types 等）。CAST(x AS TIME) 由转换器改写
    // （DF planner 无 Time 精度分支，见 scripts/mysql_mtr_to_slt.py）。
    let first_word = sql
        .trim_start()
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    let is_write_path = matches!(first_word.as_str(), "INSERT" | "UPDATE" | "REPLACE");
    let b = sql.as_bytes();
    let n = b.len();
    let mut out = String::with_capacity(sql.len() + 64);
    let mut i = 0usize;
    while i < n {
        let ch = sql[i..].chars().next().unwrap();
        // 单引号字符串体跳过：内部的 b'/FORMAT=/DATETIME 不改写
        // 单引号字符串体跳过：内部的 b'/FORMAT=/DATETIME 不改写。
        // BATCH-141 根修：字节区间搬运（&sql[start..i]）——原实现逐字节
        // `push(b as char)` 把 UTF-8 多字节按 Latin-1 宽化（'中文'→
        // 'ä¸­æ\x96\x87'，octet_length 6→12、hex 串全变——触发面：任何
        // 以 b/B 结尾的字符串字面量（如 'ab'）与闭引号构成字面 B' 子串，
        // 误中位串触发词 `upper.contains("B'")` 进慢路径）。
        if ch == '\'' {
            let start = i;
            i += 1;
            while i < n {
                if b[i] == b'\\' && i + 1 < n {
                    i += 2;
                    continue;
                }
                let is_close = b[i] == b'\'';
                i += 1;
                if is_close {
                    break;
                }
            }
            out.push_str(&sql[start..i.min(n)]);
            continue;
        }
        // ⑤ MySQL 双引号字符串字面量 → 单引号（体含空格/冒号才转，
        //    防误伤标准 SQL 的双引号标识符）
        if ch == '"' {
            let mut j = i + 1;
            while j < n {
                if b[j] == b'\\' && j + 1 < n {
                    j += 2;
                    continue;
                }
                if b[j] == b'"' {
                    break;
                }
                j += 1;
            }
            if j >= n {
                // 未闭合：原样拷贝剩余部分
                out.push_str(&sql[i..]);
                break;
            }
            let body = &sql[i + 1..j];
            // 判定"不可能是真实列名"：含空格/冒号，或日期形态（YYYY- 前缀，
            // 四位数字开头且含连字符——1997-12-31 类）。
            // BATCH-17 扩展：比较上下文的单词体也转——`fld3="Colombo"` /
            // `LIKE "%cultivation"` 双引号必是字符串（标准 SQL 双引号标识符
            // 不出现在比较运算符/LIKE/IN 右侧）。向前看已产出文本的结尾
            // token：运算符/逗号/开括号/关键字 → 字符串语义。
            let prev_trimmed = out.trim_end();
            let ends_with_keyword = |kw: &str| {
                let up = prev_trimmed.to_ascii_uppercase();
                up.ends_with(kw)
                    && up[..up.len() - kw.len()]
                        .chars()
                        .next_back()
                        .map(|c| !(c.is_ascii_alphanumeric() || c == '_'))
                        .unwrap_or(true)
            };
            let after_comparison = prev_trimmed.ends_with('=')
                || prev_trimmed.ends_with('<')
                || prev_trimmed.ends_with('>')
                || prev_trimmed.ends_with('!')
                || prev_trimmed.ends_with(',')
                || prev_trimmed.ends_with('(')
                || ends_with_keyword("LIKE")
                || ends_with_keyword("IN")
                || ends_with_keyword("THEN")
                || ends_with_keyword("ELSE")
                || ends_with_keyword("WHEN")
                || ends_with_keyword("NOT");
            let is_string_like = body.bytes().any(|c| c == b' ' || c == b':')
                || (body.len() >= 5
                    && body.as_bytes()[..4].iter().all(|c| c.is_ascii_digit())
                    && body.bytes().any(|c| c == b'-'))
                || after_comparison;
            if is_string_like {
                out.push('\'');
                for bc in body.chars() {
                    out.push(bc);
                    if bc == '\'' {
                        out.push('\'');
                    }
                }
                out.push('\'');
            } else {
                out.push('"');
                out.push_str(body);
                out.push('"');
            }
            i = j + 1;
            continue;
        }
        let word_start = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        // ⓪ TIME'..' 类型化字面量 → arrow_cast('..', 'Time64(Microsecond)')
        // （BATCH-28，仅读路径）：DF sqltorel 把 TIME'..' 硬编码
        // Time64(Nanosecond)（datafusion-sql planner.rs:790），PKS 列侧是
        // µs（plan54 D2，arrow_conv.rs:41）——unit 不一致比较/IN 直接
        // type_coercion 报错（range_types.slt 11 条实锤）。arrow_cast 是
        // DF 内置函数，显式 µs 类型与列侧精确对齐，语义等价（同一时间值）。
        if word_start
            && !is_write_path
            && i + 5 <= n
            && b[i..i + 4].eq_ignore_ascii_case(b"TIME")
            && (b[i + 4] == b'\''
                // horology 批：`time without time zone 'x'` / `time with
                // time zone 'x'`（time.slt/horology.slt 语料原句）——TIME 后
                // 跟 ` with|without time zone` 再接引号也受理（typed time）
                || (b[i + 4].is_ascii_whitespace() && {
                    let mut k = i + 5;
                    while k < n && b[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    if k < n && b[k] == b'\'' {
                        true
                    } else {
                        // 尝试 `with|without time zone '` 前缀（without 优先——
                        // "with time zone" 不是 "without..." 的前缀，顺序无关但
                        // 保持 without 先写防读者误解）
                        let rest = &sql[k..];
                        let lower_rest = rest.to_ascii_lowercase();
                        let tz_strip = if lower_rest.starts_with("without time zone") {
                            Some("without time zone".len())
                        } else if lower_rest.starts_with("with time zone") {
                            Some("with time zone".len())
                        } else {
                            None
                        };
                        if let Some(strip) = tz_strip {
                            // strip 是 rest（sql[k..]）内偏移——转全局偏移
                            // 再查 b[p]（首版偏移系混用致 b[strip] 恒非引号，
                            // TZ 形态永不命中，horology 批实锤修复）
                            let mut p = k + strip;
                            while p < n && b[p].is_ascii_whitespace() {
                                p += 1;
                            }
                            p < n && b[p] == b'\''
                        } else {
                            false
                        }
                    }
                }))
        {
            // 锚定字面量开引号：跳空白，必要时越过 `with|without time zone`
            let mut lit_open = i + 4;
            loop {
                while lit_open < n && b[lit_open].is_ascii_whitespace() {
                    lit_open += 1;
                }
                if lit_open >= n || b[lit_open] == b'\'' {
                    break;
                }
                // 尝试吃掉 `with time zone` / `without time zone`（不区分
                // 大小写，词后须空白或引号）
                let rest = &sql[lit_open..];
                let lower_rest = rest.to_ascii_lowercase();
                let matched = if lower_rest.starts_with("without time zone") {
                    "without time zone".len()
                } else if lower_rest.starts_with("with time zone") {
                    "with time zone".len()
                } else {
                    0
                };
                if matched == 0 {
                    break; // 非预期形态，交后续字面量定位失败路径
                }
                lit_open += matched;
            }
            let start = lit_open + 1;
            let mut end = start;
            while end < n && b[end] != b'\'' {
                end += 1;
            }
            if end < n {
                // 闭合字面量：'..'（体内单引号翻倍转义）
                let body = &sql[start..end];
                // plan64 时钟三刀（2026-10-20）：PG 语义允许 `TIME '完整时间戳'`
                // （time.slt:128 实锚 `TIME '2020-05-26 13:30:25.575401'` =
                // 取时间部分 13:30:25.575401）——Arrow Time64 cast 拒收带日期
                // 文本。截取时间部分（日期段丢弃）；无法识别时间段的形态原样
                // （下游报真实解析错误 = 诚实拒绝）。
                // horology 批：读侧完整规范化（截取时间段 + 紧凑→标准 +
                // T 前缀/尾部偏移剥离）——arrow_cast 的 DF cast 只认标准
                // HH:MM[:SS[.f]]。写路径不走此分支（DSQP TypedString 走
                // time_str_to_us，其内部已含同款 normalize）。
                let time_norm = pks_common::entity::ExtendedValue::normalize_pg_time_text(
                    extract_time_part(body),
                );
                out.push_str("arrow_cast('");
                for bc in time_norm.chars() {
                    out.push(bc);
                    if bc == '\'' {
                        out.push('\'');
                    }
                }
                out.push_str("', 'Time64(Microsecond)')");
                i = end + 1;
                continue;
            }
            // 未闭合：不消费，走默认字符拷贝
        }
        // ① 位串字面量 b'...' / B'...'（词边界；MySQL BIT 列语义）：
        // 全 0/1 字符 → 单引号字符串（与 BIT 列 Bytes 存储对位——直接拷字节
        // 内容；之前 BATCH-11 第二批 BIT→I64 时改为二进制转十进制数字，触发
        // bitcask fast_scan.rs:287 shift overflow，因 V3 仍按 1-bit 协议读
        // 64-bit 整数）。含其他字符 → 普通字符串 '...'。
        // 算术上下文（`0 + b'1'`）的下游会落 Cannot coerce（接受为方言差）。
        if word_start
            && (b[i] == b'b' || b[i] == b'B')
            && i + 2 <= n
            && b[i + 1] == b'\''
        {
            let start = i + 2;
            let mut end = start;
            while end < n && b[end] != b'\'' {
                end += 1;
            }
            let body = &sql[start..end];
            // 词边界右闭括号保护（数字 b 后跟单引号可能是字段名误识别）
            out.push('\'');
            out.push_str(body);
            out.push('\'');
            i = (end + 1).min(n);
            continue;
        }
        // ② EXPLAIN FORMAT=xxx → 剥离 FORMAT=xxx 保留 EXPLAIN
        if word_start && i + 15 <= n && b[i..i + 7].eq_ignore_ascii_case(b"EXPLAIN") {
            // 向后找 FORMAT= 词组（EXPLAIN [ANALYZE] FORMAT=xxx）
            let mut j = i + 7;
            while j < n && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\n' || b[j] == b'\r') {
                j += 1;
            }
            // 可选 ANALYZE 词
            if j + 7 <= n && b[j..j + 7].eq_ignore_ascii_case(b"ANALYZE") {
                let mut k = j + 7;
                while k < n && (b[k] == b' ' || b[k] == b'\t' || b[k] == b'\n' || b[k] == b'\r') {
                    k += 1;
                }
                j = k;
            }
            if j + 7 <= n && b[j..j + 6].eq_ignore_ascii_case(b"FORMAT") {
                let mut k = j + 6;
                while k < n && b[k] == b' ' {
                    k += 1;
                }
                if k < n && b[k] == b'=' {
                    // 跳过 FORMAT=xxx 到下一个空白，再吞掉这段空白（防双空格）
                    let mut m = k + 1;
                    while m < n && b[m] != b' ' && b[m] != b'\t' && b[m] != b'\n' && b[m] != b'\r' {
                        m += 1;
                    }
                    while m < n && (b[m] == b' ' || b[m] == b'\t' || b[m] == b'\n' || b[m] == b'\r')
                    {
                        m += 1;
                    }
                    // 原样输出 EXPLAIN [ANALYZE]（含其后空白原样），跳过 FORMAT=xxx
                    out.push_str(&sql[i..j]);
                    i = m;
                    continue;
                }
            }
        }
        // ③ UCASE(/LCASE( → UPPER(/LOWER(（连括号一起消费，防重复输出 '('）
        if word_start && i + 6 <= n && b[i..i + 5].eq_ignore_ascii_case(b"UCASE") && b[i + 5] == b'('
        {
            out.push_str("UPPER(");
            i += 6;
            continue;
        }
        if word_start && i + 6 <= n && b[i..i + 5].eq_ignore_ascii_case(b"LCASE") && b[i + 5] == b'('
        {
            out.push_str("LOWER(");
            i += 6;
            continue;
        }
        // ④ CAST(x AS DATETIME) → CAST(x AS TIMESTAMP)：AS 后紧跟 DATETIME 且
        //    后边界为 ) 或空白；AS 与 DATETIME 间空白原样保留
        if word_start && i + 2 <= n && b[i..i + 2].eq_ignore_ascii_case(b"AS") {
            let mut j = i + 2;
            while j < n && (b[j] == b' ' || b[j] == b'\t' || b[j] == b'\n' || b[j] == b'\r') {
                j += 1;
            }
            if j + 8 <= n && b[j..j + 8].eq_ignore_ascii_case(b"DATETIME") {
                let after = if j + 8 < n { b[j + 8] } else { b')' };
                if after == b')' || after == b' ' || after == b'\t' || after == b'\n' || after == b'\r' {
                    out.push_str("AS");
                    out.push_str(&sql[i + 2..j]);
                    out.push_str("TIMESTAMP");
                    i = j + 8;
                    continue;
                }
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    // BATCH-49R：MySQL XOR 是**布尔**运算（布尔列/NULL 语义），DF 的
    // BitXor 只认整数（parser_precedence 39 条 "Cannot infer common type
    // for bitwise operation Boolean BIT_XOR Boolean" 实锤；type_coercion
    // 在规则层之前拒绝——文本层唯一挂点）。布尔异或恒等式改写：
    //   a XOR b  →  ((a) AND (NOT (b))) OR ((NOT (a)) AND (b))
    // 三值逻辑等价（NULL 传播一致）；表达式面无副作用，AND/OR/NOT
    // 重组安全。
    rewrite_boolean_xor(&out)
}

/// 逐层消解布尔 XOR：找词边界 XOR → 取左右操作数 → 恒等式重组 → 递归
/// （操作数原文搬运，新增 AND/OR/NOT 不产 XOR，递归必收敛）。
pub(crate) fn rewrite_boolean_xor(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let n = bytes.len();
    let mut k = 0usize;
    while k + 3 <= n {
        if bytes[k..k + 3].eq_ignore_ascii_case(b"XOR") {
            let before_ok = k == 0
                || !(bytes[k - 1].is_ascii_alphanumeric() || bytes[k - 1] == b'_');
            let after = k + 3;
            let after_ok = after >= n
                || !(bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_');
            if before_ok && after_ok {
                if let (Some((ls, le)), Some((rs, re))) =
                    (scan_operand_before(bytes, k), scan_operand_after(bytes, after))
                {
                    let a = sql[ls..le].trim().to_string();
                    let b = sql[rs..re].trim().to_string();
                    let new_expr = format!(
                        "(({}) AND (NOT ({}))) OR ((NOT ({})) AND ({}))",
                        a, b, a, b
                    );
                    let rebuilt = format!("{}{}{}", &sql[..ls], new_expr, &sql[re..]);
                    return rewrite_boolean_xor(&rebuilt);
                }
            }
        }
        k += 1;
    }
    sql.to_string()
}

/// 向左扫描一个操作数：括号配对单元或原子段（标识符/字面量/一元符号/
/// 点），遇 AND/OR/XOR/NOT 关键字与边界符止。
fn scan_operand_before(bytes: &[u8], xor_at: usize) -> Option<(usize, usize)> {
    let mut i = xor_at;
    while i > 0 && bytes[i - 1].is_ascii_whitespace() {
        i -= 1;
    }
    let end = i;
    if i == 0 {
        return None;
    }
    if bytes[i - 1] == b')' {
        let mut depth = 0i32;
        while i > 0 {
            i -= 1;
            match bytes[i] {
                b')' => depth += 1,
                b'(' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((i, end));
                    }
                }
                _ => {}
            }
        }
        return None;
    }
    while i > 0 {
        let c = bytes[i - 1];
        if c.is_ascii_alphanumeric() || c == b'_' || c == b'.' || c == b'\'' {
            i -= 1;
            continue;
        }
        if (c == b'+' || c == b'-') && i >= 2 {
            let prev = bytes[i - 2];
            if !(prev.is_ascii_alphanumeric() || prev == b'_' || prev == b')') {
                i -= 1;
                continue;
            }
        }
        break;
    }
    // 尾词若是关键字，归还边界（操作数从词后开始）
    let seg = &bytes[i..end];
    let mut s = String::new();
    for &c in seg {
        if c.is_ascii_alphanumeric() || c == b'_' {
            s.push(c as char);
        } else {
            break;
        }
    }
    let upper = s.to_ascii_uppercase();
    if upper == "AND" || upper == "OR" || upper == "XOR" || upper == "NOT" {
        i = end - s.len();
    }
    if i >= end {
        return None;
    }
    Some((i, end))
}

/// 向右扫描一个操作数：括号配对单元或原子段，可选 NOT/± 前缀。
fn scan_operand_after(bytes: &[u8], from: usize) -> Option<(usize, usize)> {
    let n = bytes.len();
    let mut i = from;
    while i < n && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let start = i;
    if i >= n {
        return None;
    }
    if bytes[i] == b'(' {
        let mut depth = 0i32;
        while i < n {
            match bytes[i] {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some((start, i + 1));
                    }
                }
                _ => {}
            }
            i += 1;
        }
        return None;
    }
    if i + 3 <= n && bytes[i..i + 3].eq_ignore_ascii_case(b"NOT") {
        let after = i + 3;
        if after < n && bytes[after].is_ascii_whitespace() {
            i = after;
            while i < n && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
        }
    } else if bytes[i] == b'+' || bytes[i] == b'-' {
        i += 1;
        while i < n && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
    }
    let atom_start = i;
    while i < n {
        let c = bytes[i];
        if c.is_ascii_alphanumeric() || c == b'_' || c == b'.' || c == b'\'' {
            i += 1;
            continue;
        }
        break;
    }
    if i > atom_start {
        return Some((start, i));
    }
    None
}
