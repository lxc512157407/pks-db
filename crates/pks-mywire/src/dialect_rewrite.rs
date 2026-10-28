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
//! 待收录（BATCH-140 分类账）：无（A 类五缺口 + 列级隐转另批已全清，
//! 见 BATCH-142 §四）。
//!
//! 实现注意：透传一律按**字节区间**搬运（`&sql[range]`），禁止逐字节
//! `push(c as char)`——UTF-8 多字节会被拆成 Latin-1 垃圾（首版实测
//! '中文' → 'ä¸æ'，单测抓出）。

/// 引号区整体跳过：i 处于开启引号（'/"三型），返回闭合引号后的下标。
/// 反斜杠转义对 ' 与 " 生效，反引号标识符内反斜杠是字面量。
fn skip_quoted(sql: &str, mut i: usize) -> usize {
    let b = sql.as_bytes();
    let q = b[i];
    i += 1;
    while i < b.len() {
        if b[i] == b'\\' && q != b'`' {
            i += 2;
            continue;
        }
        if b[i] == q {
            return i + 1;
        }
        i += 1;
    }
    i
}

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
        // 小数左操作数（operand_left 点续吞修正：此前左操作数误取 5）
        assert_eq!(
            super::rewrite_div_operator("SELECT 10.5 DIV 2"),
            "SELECT TRUNCATE(10.5 / 2, 0)"
        );
    }

    #[test]
    fn cast_signed_rewritten() {
        // 铸型目标换 BIGINT + 内层 ROUND（MySQL 四舍五入 3.7→4/-3.7→-4）+
        // 序号别名消同名投影（--skip-column-names 不比列名）
        assert_eq!(
            super::rewrite_cast_signed_to_bigint("SELECT CAST(3.7 AS SIGNED)"),
            "SELECT CAST(ROUND(3.7, 0) AS BIGINT) AS __sgn1"
        );
        assert_eq!(
            super::rewrite_cast_signed_to_bigint(
                "SELECT CAST('123' AS SIGNED), CAST(3.7 AS SIGNED), CAST(3.7 AS DECIMAL(4,1)), CAST(42 AS CHAR)"
            ),
            "SELECT CAST(ROUND(TRY_CAST('123' AS DOUBLE), 0) AS BIGINT) AS __sgn1, CAST(ROUND(3.7, 0) AS BIGINT) AS __sgn2, CAST(3.7 AS DECIMAL(4,1)), CAST(42 AS CHAR)"
        );
        assert_eq!(
            super::rewrite_cast_signed_to_bigint("SELECT CAST('9' AS SIGNED INTEGER)"),
            "SELECT CAST(ROUND(TRY_CAST('9' AS DOUBLE), 0) AS BIGINT) AS __sgn1"
        );
        assert_eq!(
            super::rewrite_cast_signed_to_bigint("SELECT CAST(9 AS UNSIGNED)"),
            "SELECT CAST(ROUND(9, 0) AS BIGINT) AS __sgn1"
        );
        assert_eq!(
            super::rewrite_cast_signed_to_bigint("SELECT CAST (3.7 AS SIGNED)"),
            "SELECT CAST(ROUND(3.7, 0) AS BIGINT) AS __sgn1"
        );
        assert_eq!(
            super::rewrite_cast_signed_to_bigint("SELECT 1 AS signed_col"),
            "SELECT 1 AS signed_col"
        );
        assert_eq!(
            super::rewrite_cast_signed_to_bigint("SELECT CAST(1 AS DECIMAL(4,1))"),
            "SELECT CAST(1 AS DECIMAL(4,1))"
        );
    }

    #[test]
    fn mysql_decimal_div_rewritten() {
        assert_eq!(
            super::rewrite_mysql_decimal_div("SELECT 10/4"),
            "SELECT CAST(10 AS DECIMAL(38,0))/CAST(4 AS DECIMAL(38,0))"
        );
        // 小数字面量：scale 1 → 5 位（右侧 scale 参与：7/3.5=2.0000 对拍锚）
        assert_eq!(
            super::rewrite_mysql_decimal_div("SELECT 10.5/2"),
            "SELECT CAST(10.5 AS DECIMAL(38,1))/CAST(2 AS DECIMAL(38,0))"
        );
        // 右小数字面量：右 scale 参与（10/4.0000=2.5000 对拍锚）
        assert_eq!(
            super::rewrite_mysql_decimal_div("SELECT 10/4.0000"),
            "SELECT CAST(10 AS DECIMAL(38,0))/CAST(4.0000 AS DECIMAL(38,4))"
        );
        // 列操作数：scale 未知按 0（诚实边界）
        assert_eq!(
            super::rewrite_mysql_decimal_div("select a/b from t"),
            "select CAST(a AS DECIMAL(38,0))/CAST(b AS DECIMAL(38,0)) from t"
        );
        // 串/注释透传；块注释的 / 不误伤
        assert_eq!(
            super::rewrite_mysql_decimal_div("SELECT 'a/b'"),
            "SELECT 'a/b'"
        );
        assert_eq!(
            super::rewrite_mysql_decimal_div("SELECT /* x/y */ 1"),
            "SELECT /* x/y */ 1"
        );
        // 幂等：已包 CAST 的不二次包
        let once = super::rewrite_mysql_decimal_div("SELECT 10/4");
        let twice = super::rewrite_mysql_decimal_div(&once);
        assert_eq!(once, twice, "幂等");
    }


    #[test]
    fn div_rewritten_tail() {
        assert_eq!(
            super::rewrite_div_operator("select a div b from t"),
            "select TRUNCATE(a / b, 0) from t"
        );
        // 标识符含 div 不误伤
        assert_eq!(super::rewrite_div_operator("SELECT division"), "SELECT division");
        // 小数左操作数（operand_left 点续吞修正：此前左操作数误取 5）
        assert_eq!(
            super::rewrite_div_operator("SELECT 10.5 DIV 2"),
            "SELECT TRUNCATE(10.5 / 2, 0)"
        );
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
        // DIV→TRUNCATE 后内层 `/` 再经 DECIMAL 化（MySQL div_scale 链）：
        // TRUNCATE(CAST..)/CAST.., 0——值面 3 同 MySQL 10 DIV 3
        //（truncate UDF 已补 DECIMAL 入参臂）
        assert_eq!(
            super::rewrite_mysql_dialect("SELECT 10 DIV 3, LENGTH('中文')"),
            "SELECT TRUNCATE(CAST(10 AS DECIMAL(38,0))/ CAST(3 AS DECIMAL(38,0)), 0), octet_length('中文')"
        );
    }

    // ── BATCH-142 §四另批：Utf8 列隐转 ──
    fn ct_name() -> Vec<String> {
        vec!["name".to_string()]
    }

    #[test]
    fn string_column_arith_coerced() {
        // 三探针之 name+0（真 MySQL：行1 '75'→75，行2 'abc'→0）
        assert_eq!(
            super::rewrite_string_column_coercion("SELECT name+0 FROM ct", &ct_name()),
            "SELECT COALESCE(TRY_CAST(name AS DOUBLE),0)+0 FROM ct"
        );
        // 右侧列：0+name
        assert_eq!(
            super::rewrite_string_column_coercion("SELECT 0+name FROM ct", &ct_name()),
            "SELECT 0+COALESCE(TRY_CAST(name AS DOUBLE),0) FROM ct"
        );
        // 空白容忍 + >= 形态（包裹吞操作数尾空白，产物合法）
        assert_eq!(
            super::rewrite_string_column_coercion("SELECT name >= 70 FROM ct", &ct_name()),
            "SELECT COALESCE(TRY_CAST(name AS DOUBLE),0)>= 70 FROM ct"
        );
        // 表.列 限定名
        assert_eq!(
            super::rewrite_string_column_coercion("SELECT t.name+0 FROM ct t", &["t.name".to_string()]),
            "SELECT COALESCE(TRY_CAST(t.name AS DOUBLE),0)+0 FROM ct t"
        );
    }

    #[test]
    fn string_column_compare_lit_untouched() {
        // 列 vs 串字面量：Utf8 字典序类型化比较（MySQL 同 DF），双规则都不动
        assert_eq!(
            super::rewrite_string_column_coercion("SELECT * FROM ct WHERE name='abc'", &ct_name()),
            "SELECT * FROM ct WHERE name='abc'"
        );
        // 非列名（id 不在 str_cols）零动作
        assert_eq!(
            super::rewrite_string_column_coercion("SELECT id+0 FROM ct", &ct_name()),
            "SELECT id+0 FROM ct"
        );
        // 双引号串窄门（MySQL 默认 sql_mode 双引号即串；首版漏判致列侧
        // 误包 → DF "coalesce should have been simplified to case"——
        // 对拍 stash 对照实锤，回归锚）
        assert_eq!(
            super::rewrite_string_column_coercion("SELECT id FROM ct WHERE name = \"abc\"", &ct_name()),
            "SELECT id FROM ct WHERE name = \"abc\""
        );
        // 空列集零动作
        assert_eq!(
            super::rewrite_string_column_coercion("SELECT name+0 FROM ct", &[]),
            "SELECT name+0 FROM ct"
        );
    }

    #[test]
    fn string_column_set_zone_untouched() {
        // UPDATE SET 赋值区的 = 非比较：透传
        assert_eq!(
            super::rewrite_string_column_coercion(
                "UPDATE ct SET name = 'x' WHERE id = 1",
                &ct_name()
            ),
            "UPDATE ct SET name = 'x' WHERE id = 1"
        );
        // WHERE 区的列比较仍改写（SET 透传只限赋值区）——写路径（UPDATE）
        // 用 strict_double 形态（BATCH-142 §三②：MySQL 严格模式读写不对称，
        // WHERE 串列数值比较非数值文本报 1292）
        assert_eq!(
            super::rewrite_string_column_coercion(
                "UPDATE ct SET name = 'x' WHERE name = 75",
                &ct_name()
            ),
            "UPDATE ct SET name = 'x' WHERE strict_double(name)= 75"
        );
        // 读路径（SELECT）保持宽松形态——读写不对称锚
        assert_eq!(
            super::rewrite_string_column_coercion(
                "SELECT id FROM ct WHERE name = 75",
                &ct_name()
            ),
            "SELECT id FROM ct WHERE COALESCE(TRY_CAST(name AS DOUBLE),0)= 75"
        );
        // DELETE WHERE 同 UPDATE（写路径严格）
        assert_eq!(
            super::rewrite_string_column_coercion(
                "DELETE FROM ct WHERE name = 75",
                &ct_name()
            ),
            "DELETE FROM ct WHERE strict_double(name)= 75"
        );
    }

    #[test]
    fn literal_rule_yields_to_typed_compare() {
        // 窄门回归：非串标识符 op 串字面量的比较不再包字面量侧
        // （WHERE name='abc' / d='2020-01-01' 的列值语义门）
        assert_eq!(
            super::rewrite_string_numeric_coercion("SELECT * FROM t WHERE name='abc'"),
            "SELECT * FROM t WHERE name='abc'"
        );
        assert_eq!(
            super::rewrite_string_numeric_coercion("SELECT * FROM t WHERE d='2020-01-01'"),
            "SELECT * FROM t WHERE d='2020-01-01'"
        );
        // 原有语义保持：串字面量在算术上下文仍数值化；串=数值仍包
        assert_eq!(
            super::rewrite_string_numeric_coercion("SELECT '5'+'4'"),
            "SELECT COALESCE(TRY_CAST('5' AS DOUBLE),0)+COALESCE(TRY_CAST('4' AS DOUBLE),0)"
        );
        assert_eq!(
            super::rewrite_string_numeric_coercion("SELECT '5'=5"),
            "SELECT COALESCE(TRY_CAST('5' AS DOUBLE),0)=5"
        );
        // 函数调用 op 串字面量（非标识符）不改——函数返回类型语境未定
        assert_eq!(
            super::rewrite_string_numeric_coercion("SELECT concat('a','b')='x'"),
            "SELECT concat('a','b')='x'"
        );
    }

    #[test]
    fn column_coercion_multibyte_safe() {
        // 串/注释透传区 UTF-8 字节区间搬运（BATCH-142 坑记档回归）
        assert_eq!(
            super::rewrite_string_column_coercion(
                "SELECT name+0, '中文' FROM ct -- 注释 name+0",
                &ct_name()
            ),
            "SELECT COALESCE(TRY_CAST(name AS DOUBLE),0)+0, '中文' FROM ct -- 注释 name+0"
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
            loop {
                while k > 0 && (b[k - 1].is_ascii_alphanumeric() || b[k - 1] == b'_') {
                    k -= 1;
                }
                // 限定名/小数：`.` 前是词字符则吞点续吞（`t.col` 限定名、
                // `1.5` 小数同为单操作数——此前 `10.5 DIV 2` 左操作数取错成 5）
                if k > 1
                    && b[k - 1] == b'.'
                    && (b[k - 2].is_ascii_alphanumeric() || b[k - 2] == b'_')
                {
                    k -= 1;
                } else {
                    break;
                }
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
        // 限定名/数字字面量续吞：`t.col`（点前是词字符）、`1.5`/`1e-3`——
        // 与 operand_left 的点规则对称，限定名是单操作数
        while j + 1 < b.len()
            && b[j] == b'.'
            && (b[j - 1].is_ascii_alphanumeric() || b[j - 1] == b'_')
            && (b[j + 1].is_ascii_alphanumeric() || b[j + 1] == b'_')
        {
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
            let (_s2, e2) = operand_right(sql, k)?;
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
    let s = rewrite_mysql_decimal_div(&s);
    let s = rewrite_cast_signed_to_bigint(&s);
    let s = rewrite_string_numeric_coercion(&s);
    let s = rewrite_comparison_chain(&s);
    rewrite_length_to_octet(&s)
}
// ── CAST AS SIGNED/UNSIGNED 铸型（BATCH-142 §三②附带 · SKIP_MISSING 收口）──
// MySQL 专有铸型目标 `CAST(x AS SIGNED [INTEGER])` / `UNSIGNED`——sqlparser
// 收为 Custom 类型，DF convert_data_type 落 "Unsupported SQL type SIGNED"
//（REGCLASS 同族；但 SIGNED 不能剥 cast——`'123'`→123 需真转换）。
// 两层语义差一并修：
// ①铸型目标换 DF 原生 BIGINT（MySQL SIGNED = 64 位有符号；UNSIGNED 统一
//   BIGINT——负值 unsigned 溢出面语料无此形，UInt64 CAST 行为不稳）；
// ②取整口径：MySQL 对小数四舍五入（3.7→4、-3.7→-4 half-away-from-zero
//   实测），DF CAST→Int64 截断（3.7→3）——内层包 ROUND(x,0)。
// 同名投影（DF "Projections require unique expression names"）：产物加
// 序号别名 `__sgn<N>`——harness/客户端 --skip-column-names 不比列名，
// 值面不受影响；MySQL 无别名时列名=原文（列名面不在本批）。
pub(crate) fn rewrite_cast_signed_to_bigint(sql: &str) -> String {
    // 两遍法：先收集所有 CAST..AS SIGNED/UNSIGNED 的原文区间，再**从后往前**
    // 整段替换（后面的偏移不受前面替换影响——比 out 截断法少一类偏移 bug）
    let b = sql.as_bytes();
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut spans: Vec<(usize, usize)> = Vec::new(); // (CAST 词首, 右括号后)
    let mut i = 0usize;
    while i < b.len() {
        let c = b[i];
        if c == b'\'' || c == b'"' || c == b'`' {
            i = skip_quoted(sql, i);
            continue;
        }
        // 独立词 AS → 后续 SIGNED/UNSIGNED [INTEGER]
        if (c == b'a' || c == b'A')
            && (i + 1 < b.len() && (b[i + 1] == b's' || b[i + 1] == b'S'))
            && (i + 2 >= b.len() || !is_word(b[i + 2]))
            && (i == 0 || !is_word(b[i - 1]))
        {
            let mut j = i + 2;
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            let hit = [(&b"UNSIGNED"[..], 8usize), (&b"SIGNED"[..], 6usize)]
                .into_iter()
                .find(|(w, _)| {
                    b[j..].len() >= w.len()
                        && b[j..j + w.len()].eq_ignore_ascii_case(w)
                        && (j + w.len() >= b.len() || !is_word(b[j + w.len()]))
                });
            if let Some((_, wlen)) = hit {
                let mut k = j + wlen;
                // 尾随可选 INTEGER（SIGNED INTEGER 整体形态）——先跳空白再比词
                while k < b.len() && b[k].is_ascii_whitespace() {
                    k += 1;
                }
                if b[k..].len() >= 7
                    && b[k..k + 7].eq_ignore_ascii_case(b"INTEGER")
                    && (k + 7 >= b.len() || !is_word(b[k + 7]))
                {
                    k += 7;
                }
                if let Some(open) = find_last_unclosed_cast(sql, i) {
                    // 吞铸型词后的闭括号
                    let mut m = k;
                    while m < b.len() && b[m].is_ascii_whitespace() {
                        m += 1;
                    }
                    let end = if m < b.len() && b[m] == b')' { m + 1 } else { k };
                    spans.push((open, end));
                    i = end;
                    continue;
                }
                i = k;
                continue;
            }
        }
        i += 1;
    }
    if spans.is_empty() {
        return sql.to_string();
    }
    // 从后往前替换（偏移不受前替换影响；区间互不重叠）；序号按出现顺序
    //（reverse 后 n 递增——真序号 = spans.len()-n）
    spans.reverse();
    let total = spans.len();
    let mut out = sql.to_string();
    for (n, (paren, end)) in spans.iter().enumerate() {
        // 内层表达式：paren+1 .. 区间内最近 " AS "（rfind 兼小写 as 形态）
        let region = &sql[paren + 1..*end];
        let as_pos = region
            .to_ascii_lowercase()
            .rfind(" as ")
            .map(|p| paren + 1 + p)
            .unwrap_or(paren + 1);
        let inner = sql[paren + 1..as_pos].trim();
        // DF ROUND 不收 Utf8（`ROUND('123',0)` Internal error 实锚）——
        // 串字面量先 TRY_CAST 成 DOUBLE（MySQL 隐转同语义；非数值串 →
        // NULL 透传，报错面语料无此形）
        let inner_num = if inner.starts_with('\'') || inner.starts_with('"') {
            format!("TRY_CAST({inner} AS DOUBLE)")
        } else {
            inner.to_string()
        };
        let repl = format!("CAST(ROUND({inner_num}, 0) AS BIGINT) AS __sgn{}", total - n);
        // 替换区间从 CAST 词首起：paren 前跳空白（`CAST (` 形态 paren-4 会
        // 差 1——字节位实锚），与 finder 的 w 逻辑同源
        let sb = sql.as_bytes();
        let mut w = *paren;
        while w > 0 && sb[w - 1].is_ascii_whitespace() {
            w -= 1;
        }
        let cast_start = w.saturating_sub(4);
        out.replace_range(cast_start..*end, &repl);
    }
    out
}
fn find_last_unclosed_cast(sql: &str, pos: usize) -> Option<usize> {
    let b = sql.as_bytes();
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    // pos 前所有 "CAST(" 词出现位置，从最近往前找第一个"在 pos 时刻未闭合"的：
    // 简化（语料形态平坦，无跨 CAST 嵌套）：取最近一个词法 CAST(。
    let mut i = pos;
    loop {
        // 找上一个 '('
        let Some(open) = sql[..i].rfind('(') else {
            return None;
        };
        // CAST 与 ( 之间允许空白（`CAST (` 形态）——跳过后对词首。
        // 注意 CAST 是 **4 字母**（旧版误比 5 字节恒假——' CAST' 多吞前导，
        // 单测探针 P5 实锚）
        let mut w = open;
        while w > 0 && b[w - 1].is_ascii_whitespace() {
            w -= 1;
        }
        if w >= 4
            && b[w - 4..w].eq_ignore_ascii_case(b"CAST")
            && (w - 4 == 0 || !is_word(b[w - 5]))
        {
            return Some(open); // 返回开括号位置（inner 提取从 paren+1 起——
                                // `CAST (` 空白形态 open+5 会多吞 '('）
        }
        // 非 CAST 的括号（函数调用等）——继续往更早找
        i = open;
        if i == 0 {
            return None;
        }
    }
}
// ── `/` 除法 DECIMAL 口径（BATCH-142 §三移交项 · 2026-10-27 前端收口）───
// MySQL `/` 恒产 DECIMAL（div_scale_increment=4：结果 scale = 左 scale+4），
// DF `/` 对整型产整除。对拍实测 DF 的 DECIMAL 除法输出 scale 规则与 MySQL
// 同构（左操作数 scale + 4）——`CAST(左 AS DECIMAL(38, 左scale))/右` 即逐值
// 对齐：`10/4`→CAST(...,0)→2.5000（4 位）；`10.5/2`→CAST(...,1)→5.25000。
// 左 scale 从字面量文本推导（小数位数；无小数 = 0）。列操作数 scale 未知
// （catalog 无 DECIMAL 精度位），按 scale 0 处理——列除法的对齐留给列级
// 隐转同款 catalog 通道另批。改写顺序在 DIV 之后（DIV 已翻译成 TRUNCATE，
// 不会二次命中）、串隐转之前（隐转产物 COALESCE(TRY_CAST...) 也可作左值）。

/// `/` 除法左操作数 DECIMAL 化（MySQL div_scale 语义，前端文本层）。
pub(crate) fn rewrite_mysql_decimal_div(sql: &str) -> String {
    let b = sql.as_bytes();
    let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut work = sql.to_string();
    loop {
        let wb = work.as_bytes();
        let mut i = 0usize;
        let mut replaced = false;
        while i < wb.len() {
            // 串/注释透传
            let c = wb[i];
            if c == b'\'' || c == b'"' || c == b'`' {
                i = skip_quoted(&work, i);
                continue;
            }
            if c == b'-' && i + 1 < wb.len() && wb[i + 1] == b'-' {
                while i < wb.len() && wb[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            // 块注释 /* … */ 整段跳过（内部 x/y 的 / 不作除法；扫描-重建
            // 模式只需推进 i，不改写即透传）
            if c == b'/' && i + 1 < wb.len() && wb[i + 1] == b'*' {
                i += 2;
                while i + 1 < wb.len() && !(wb[i] == b'*' && wb[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(wb.len());
                continue;
            }
            // `//`？SQL 无此算子；裸 `/` 且**不是** `*/`（块注释尾）——找左右操作数
            if c == b'/' && (i == 0 || wb[i - 1] != b'*') && i + 1 < wb.len() && wb[i + 1] != b'*' {
                let Some(l) = operand_left(&work, i) else {
                    i += 1;
                    continue;
                };
                let lseg = work[l..i].trim().to_string();
                // 左 scale：小数字面量数小数位；其它（列/函数/串隐转产物）按
                // 0（诚实边界见模块注）。已包 CAST DECIMAL 的不二次包（幂等）。
                // DIV 产物 `TRUNCATE(10/3,0)` 内层的 `/` 照包——truncate UDF
                // 已补 DECIMAL 入参臂（值面 TRUNCATE(3.3333,0)=3 同 MySQL）。
                let l_already = lseg.to_ascii_uppercase().contains(" AS DECIMAL");
                if l_already || lseg.is_empty() {
                    i += 1;
                    continue;
                }
                let lscale = decimal_scale_of(&lseg);
                let newl = format!("CAST({lseg} AS DECIMAL(38,{lscale}))");
                work = format!("{}{}{}", &work[..l], newl, &work[i..]);
                // 右操作数：同样 CAST（右小数字面量的 scale 参与 DF 结果 scale
                // ——对拍全家福 `10/4.0000`=2.5000、`7/3.5`=2.0000 实锚：右也
                // 包 CAST(38,右scale) 后与 MySQL 逐值对齐）。改写后 work 变长，
                // 右操作数用 operand_right 重新定位。
                let shift = newl.len() - lseg.len();
                let slash = i + shift;
                if let Some((rs, re)) = operand_right(&work, slash + 1) {
                    let rseg = work[rs..re].trim().to_string();
                    let r_already = rseg.to_ascii_uppercase().contains(" AS DECIMAL");
                    if !r_already && !rseg.is_empty() && is_plain_operand(&rseg) {
                        let rscale = decimal_scale_of(&rseg);
                        let newr = format!("CAST({rseg} AS DECIMAL(38,{rscale}))");
                        work = format!("{}{}{}", &work[..rs], newr, &work[re..]);
                    }
                }
                replaced = true;
                break;
            }
            i += 1;
        }
        if !replaced {
            return work;
        }
    }
}

/// 字面量文本的小数位数（`10.5`→1，`10`/`'75'`/`abc`→0）。
/// 简单操作数判定（数字字面量/标识符/限定名——可安全 CAST 包裹的形态）；
/// 函数调用/括号组/串（已由左规则各自处理或不适用）不含。
fn is_plain_operand(seg: &str) -> bool {
    let t = seg.trim().trim_start_matches('-');
    !t.is_empty()
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// 字面量文本的小数位数（`10.5`→1，`10`/`'75'`/`abc`→0）。
fn decimal_scale_of(seg: &str) -> u32 {
    let t = seg.trim();
    // 负号前缀剥掉
    let t = t.strip_prefix('-').unwrap_or(t);
    // 纯数字字面量（允许单个小数点）
    if !t.chars().all(|c| c.is_ascii_digit() || c == '.') || t.matches('.').count() > 1 {
        return 0;
    }
    t.split('.').nth(1).map(|f| f.len() as u32).unwrap_or(0)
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
            // 两侧形态：串+串 的比较是字典序（MySQL 同），不动；
            // 只有"串 vs 非串"或算术上下文中的串才数值化。
            // 窄门（另批列级隐转配套）："非串标识符 op 串字面量"的比较
            // 是列值语义门（`WHERE name='abc'` Utf8 列、`d='2020-01-01'`
            // 日期列——真 MySQL 走类型化比较/日期解析，不走数值化），
            // 本层不包字面量侧，交 catalog 感知的列级规则按列型裁决。
            let left_seg = operand_left(&work, i).map(|l| work[l..i].trim().to_string());
            let right_seg = operand_right(&work, i + olen)
                .map(|(rs, re)| work[rs..re].trim().to_string());
            let starts_str = |s: &Option<String>| {
                s.as_deref().map(|t| t.starts_with('\'')).unwrap_or(false)
            };
            let left_is_str = starts_str(&left_seg);
            let right_is_str = starts_str(&right_seg);
            if left_is_str && right_is_str && !is_arith {
                i += olen;
                continue;
            }
            if !left_is_str && right_is_str && !is_arith {
                let lhs_plain = left_seg
                    .as_deref()
                    .map(|t| {
                        t != "*" && t.rsplit('.').next().map(|w| !w.eq_ignore_ascii_case("*")).unwrap_or(true)
                    })
                    .unwrap_or(false);
                if lhs_plain {
                    i += olen;
                    continue;
                }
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

// ── Utf8 列隐转（BATCH-142 §四"另批"——列级数值化）────────────────────
// MySQL：字符串列参与算术/比较先数值化（前缀解析，非数值→0）——
// `name+0` → 75/0、`WHERE name=75`、`name>70` 命中数值匹配行。
// DF 报 `Cannot coerce Utf8 + Int64` 拒收。改写：算术(+ - * / %)与
// 比较(= <> != < <= > >=)操作符邻接的 str_cols 列名包
// `COALESCE(TRY_CAST(col AS DOUBLE),0)`（真 MySQL 8.0.46 WSL 实测基线：
// name+0 → 75/0；name=75 → 命中 id=1；name>70 → 命中 id=1）。
//
// 形态匹配沿用 operand_left/operand_right 操作数边界（词/串/括号组/函数
// 调用全形态），**非正则词边界**——`t.col` 限定名/函数调用紧邻
// (`concat(a,b)+0`) 同得到包裹。窄门三处：
// - `WHERE name='abc'` 列 vs 串字面量：真 MySQL 走 Utf8 字典序类型化
//   比较，**不改**（上游字面量规则已让位，见其"窄门"注记）；
// - UPDATE ... SET 列赋值区透传（`SET name='x'` 的 = 是赋值非比较）；
// - 列对列（Utf8 vs Utf8）不动——DF 同型比较本就通。

/// Utf8 列数值化改写（词法层，操作符驱动 + 列名集感知）。
/// `str_cols`：本语句 FROM 表的 String 列集（exec 侧从 entity_graph catalog
/// 收集，含 `表.列` 双形态展开；空集零动作）。
pub(crate) fn rewrite_string_column_coercion(sql: &str, str_cols: &[String]) -> String {
    if str_cols.is_empty() {
        return sql.to_string();
    }
    // BATCH-142 §三②：MySQL 严格模式写路径读写不对称——SELECT 容忍截断
    // （COALESCE 宽松形态）；UPDATE/DELETE 的 WHERE 串列数值比较遇非数值
    // 文本报 1292（真 MySQL 实测：UPDATE..WHERE name=75 → ERROR 1292
    // Truncated incorrect DOUBLE: 'abc' 且不落库；SELECT 同条件只警告）。
    // 写路径的 WHERE 包裹产物换 strict_double(col)（DF 求值期抛错 = 整句
    // 失败 = 不落库，与回滚语义同构）。SET 赋值区仍透传（set_zone 判定）。
    let lower_head = sql.trim_start().to_ascii_lowercase();
    let is_write_stmt = lower_head.starts_with("update ") || lower_head.starts_with("delete ");
    // UPDATE 透传：SET 赋值区的 = 非比较。词法定位 " set " 词到句尾/ WHERE
    // 前（MySQL UPDATE 单 SET 子句，近似足够）。
    let b0 = sql.as_bytes();
    let mut set_zone: Option<(usize, usize)> = None;
    {
        let lower = sql.to_ascii_lowercase();
        let lb = lower.as_bytes();
        let is_word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
        let mut i = 0usize;
        while lb[i..].starts_with(b"update ") == false {
            i += 1;
            if i >= lb.len() {
                break;
            }
        }
        if i + 7 <= lb.len() {
            // UPDATE 后找独立词 set（跳过引号区），SET 区到 WHERE/末尾
            let mut j = i + 7;
            while j + 3 <= lb.len() {
                if b0[j] == b'\'' || b0[j] == b'"' || b0[j] == b'`' {
                    j = skip_quoted(sql, j);
                    continue;
                }
                let word_start = j == 0 || !is_word(lb[j - 1]);
                let word_end = j + 3 >= lb.len() || !is_word(lb[j + 3]);
                if word_start && word_end && lb[j..j + 3] == *b"set" {
                    break;
                }
                j += 1;
            }
            if j + 3 <= lb.len() {
                let mut k = j + 3;
                while k < lb.len() {
                    if b0[k] == b'\'' || b0[k] == b'"' || b0[k] == b'`' {
                        k = skip_quoted(sql, k);
                        continue;
                    }
                    if lb[k..].starts_with(b" where ") {
                        break;
                    }
                    k += 1;
                }
                set_zone = Some((j, k));
            }
        }
    }
    let in_set_zone = |pos: usize| -> bool {
        set_zone.map(|(s, e)| pos >= s && pos < e).unwrap_or(false)
    };

    let mut work = sql.to_string();
    loop {
        let wb = work.as_bytes();
        let mut i = 0usize;
        let mut replaced = false;
        while i < wb.len() {
            let c = wb[i];
            // 串/反引号/双引号区透传
            if c == b'\'' || c == b'"' || c == b'`' {
                i = skip_quoted(&work, i);
                continue;
            }
            if c == b'-' && i + 1 < wb.len() && wb[i + 1] == b'-' {
                while i < wb.len() && wb[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            // 算术/比较操作符（形态判定与字面量规则同款）
            let olen: usize = match c {
                b'+' | b'-' if i > 0 => 1,
                b'*' | b'/' | b'%' => 1,
                b'=' => 1,
                b'<' => {
                    if i + 1 < wb.len() && (wb[i + 1] == b'>' || wb[i + 1] == b'=') {
                        2
                    } else if i + 1 < wb.len() && wb[i + 1] == b'<' {
                        i += 2;
                        continue; // << 位移
                    } else {
                        1
                    }
                }
                b'>' => {
                    if i + 1 < wb.len() && (wb[i + 1] == b'=' || wb[i + 1] == b'>') {
                        2
                    } else {
                        1
                    }
                }
                b'!' if i + 1 < wb.len() && wb[i + 1] == b'=' => 2,
                _ => {
                    i += 1;
                    continue;
                }
            };
            // 一元 ± 判定（前一非空白是操作数结尾 → 二元）
            if c == b'+' || c == b'-' {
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
            // SET 赋值区透传
            if in_set_zone(i) {
                i += olen;
                continue;
            }
            // 两侧操作数是否 str_cols 列（裸名或 表.列）
            let is_str_col = |seg: &str| -> bool {
                let t = seg.trim();
                str_cols.iter().any(|c| c.eq_ignore_ascii_case(t))
            };
            let l = operand_left(&work, i);
            let r = operand_right(&work, i + olen);
            let left_col = l.map(|s| is_str_col(&work[s..i]));
            let right_col = r.map(|(rs, re)| is_str_col(&work[rs..re]));
            // 列 vs 串字面量：Utf8 字典序类型化比较（MySQL 同 DF），不改。
            // 串字面量含 ' 与 " 双形态（MySQL 默认 sql_mode 双引号即串；
            // `name="abc"` 若误包列侧，DF 对 COALESCE+该操作数组合炸
            // "coalesce should have been simplified to case"——对拍实锤）
            let starts_lit = |t: &str| t.starts_with('\'') || t.starts_with('"');
            let right_is_lit = r
                .map(|(rs, re)| starts_lit(work[rs..re].trim()))
                .unwrap_or(false);
            let left_is_lit = l
                .map(|s| starts_lit(work[s..i].trim()))
                .unwrap_or(false);
            // 包裹产物：读路径宽松（COALESCE 截断为 0）；写路径严格
            // （strict_double 非数值文本抛 1292——MySQL 读写不对称实锚）。
            // in_set_zone 拦 SET 赋值；写路径只对 WHERE 语义生效。
            let wrap = |seg: &str| -> String {
                if is_write_stmt && !in_set_zone(i) {
                    format!("strict_double({seg})")
                } else {
                    format!("COALESCE(TRY_CAST({} AS DOUBLE),0)", seg)
                }
            };
            // 左侧列
            if left_col == Some(true) && !right_is_lit {
                let l = l.unwrap();
                let seg = work[l..i].trim().to_string();
                let newl = wrap(&seg);
                work = format!("{}{}{}", &work[..l], newl, &work[i..]);
                replaced = true;
                break;
            }
            // 右侧列
            if right_col == Some(true) && !left_is_lit {
                let (rs, re) = r.unwrap();
                let seg = work[rs..re].trim().to_string();
                let newr = wrap(&seg);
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
