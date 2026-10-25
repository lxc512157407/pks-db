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
}
