//! BIT 算术文本桥（自 text_rewrite.rs 1:1 下沉）：rewrite_bit_arith_text_sql。

//! 文本预处理桥（自 mysql_type_bridge.rs 1:1 下沉）：BIT 算术 SQL 改写 + 投影名去重。

//! MySQL 类型兼容桥接（BATCH-43，语料战役 B41v2 台账三分法定矿；
//! BATCH-49 评审三轮修复：NULL 语义、值语义、挂载架构）。
//!
//! 病灶（101 全量 sweep 台账，2026-09-24）：
//! - `Cannot coerce arithmetic expression Binary + Int64` ×52：BIT 列算术
//!   探针（`a+0`，MTR 惯用）。
//! - 数值列 `IS TRUE/FALSE` 真值断言 ×15；`LIKE` 数值左操作数 ×4。
//!
//! **双层架构（BATCH-49 对拍实证拆定）**——两类病灶在 DF 管线的炸点不同：
//! - BIT/BINARY 算术：`Binary + Int64` 在 **SqlToRel 构造 Projection 求输出
//!   类型时即抛**（`create_logical_plan` 内部，`Expr::get_type` →
//!   `BinaryTypeCoercion::solve`）——analyzer/optimizer **任何规则形态都
//!   见不到该 plan**（三层探针实录：OptimizerRule 挂载位在其后 →
//!   AnalyzerRule 上链但 `analyze` 零触发 → `create_logical_plan` 直接
//!   Err）。该面由 **文本预处理层** 桥接（`PksSessionContext::sql` 的
//!   rewrite 链，`rewrite_bit_arith_text`）：`col+0` →
//!   `BIN_TO_NUM(CAST(col AS TEXT))+0`；位串字面量算术紧邻同理。
//! - 数值列 `IS TRUE/FALSE`、`LIKE` 数值左操作数：SqlToRel 不对谓词求
//!   算术类型（IsTrue/Like 恒 Boolean），**到得了 analyzer**——本规则
//!   （AnalyzerRule，插 type_coercion 之前）在此面生效。
//!
//! 值语义：BIT 列存储 = 位串 ASCII 文本（parser b'101'→'101' + translator
//! `Dt::Bit→FieldType::Bytes`）；MySQL `b'101'+0`=5（二进制位值）——
//! `BIN_TO_NUM`（Oracle 同名同语义）按基数 2 解析，非位串文本 → NULL。
//!
//! IS 谓词 NULL 语义（BATCH-49 修复）：IS TRUE/FALSE 恒不产 NULL
//! （`NULL IS NOT TRUE`=true）——`IS NOT TRUE/FALSE` 改写必须带
//! `OR (col IS NULL)` 分支，裸比较会错丢 NULL 行。
//!
//! 保守边界：规则只改写 DF 必然报错的类型组合；文本桥只匹配 Bytes 列/
//! 位串字面量的算术紧邻形态（词边界）——Bytes 列算术在本引擎必炸，
//! 改写只救不破。

use datafusion::arrow::datatypes::DataType;
use datafusion::common::tree_node::{Transformed, TreeNode};
use datafusion::common::{plan_err, Result, ScalarValue};
use datafusion::config::ConfigOptions;
use datafusion::logical_expr::expr::ScalarFunction;
use datafusion::logical_expr::expr_schema::ExprSchemable;
use datafusion::logical_expr::expr::BinaryExpr;
use datafusion::logical_expr::{
    ColumnarValue, Expr, LogicalPlan, Operator, ScalarFunctionArgs, ScalarUDF,
    ScalarUDFImpl, Signature, Volatility,
};
use datafusion::optimizer::analyzer::AnalyzerRule;
use std::sync::Arc;

/// BIT/十六进制算术探针的文本层桥接（纯函数，`PksSessionContext::sql`
/// rewrite 链**链首**调用——位于位串改写之前、create_logical_plan 之前，
/// 该层是规则层不可达面的唯一挂点，见模块头"双层架构"）。
///
/// 窄匹配五形态（词边界 + 算术紧邻；Bytes 列算术在本引擎必炸——改写
/// 只救不破，合法表达式零动作）：
/// ① `<bytes_col> <op> <数字>` / 对称（裸列名，不含 `t.col` 限定——MTR
///    探针实面为裸列名；pre 允 `(` 覆盖函数参数位 hex(b+0)）
///    → `BIN_TO_NUM(CAST(col AS TEXT)) <op> <数字>`
/// ② `<数字> <op> b'位串'` / 对称（**原始前缀形态**：b'101'+0=5 与普通
///    常量 '101'+0=101 同形异义，前缀是唯一区分——故挂链首位串改写前）
///    → `<数字> <op> BIN_TO_NUM('位串')`（空体 b'' → 0）
/// ④ `<数字> <op> X'hex'` / 对称 → `CAST(CONV('hex',16,10) AS BIGINT)`
/// ⑤ `0xHEX <op> <数字>` / 对称 / `0xHEX <op> 0xHEX`（双边）
///    → `CAST(CONV('HEX',16,10) AS BIGINT)`（CONV 为 fn_tail 已注册 UDF）
/// op 集含位运算 | & 与比较符 = <> != < <= > >=（varbinary `0x41|0x7f`
/// 与 `where a > 40` 谓词实面——Bytes 列与数字的比较同在 SqlToRel 炸）。
/// 十六进制 64 位满值溢出 i64 → NULL（MySQL 出 u64 极值，方言差边缘）。
pub(crate) fn rewrite_bit_arith_text_sql(sql: &str, bytes_cols: &[String]) -> String {
    use regex::Regex;
    // 挖洞字符串字面量（哨兵 \0 B<n> Z\0，字母体防被数字规则误吃）：
    // 带 b/B/x/X 前缀的引号体**不挖**（位串/十六进制串是下方 ②④ 规则的
    // 处理对象）；普通字符串挖出保护——常量内的 "a+0" 形态零动作。
    let mut lits: Vec<String> = Vec::new();
    let sheltered = match Regex::new(r"(?P<pfx>[bBxX])?'(?P<body>([^']|'')*)'") {
        Ok(re) => re
            .replace_all(sql, |c: &regex::Captures| {
                if c.name("pfx").is_some() {
                    return c[0].to_string();
                }
                let lit = c[0].to_string();
                lits.push(lit.clone());
                format!("\u{0}B{}Z\u{0}", lits.len() - 1)
            })
            .into_owned(),
        Err(_) => sql.to_string(),
    };
    let mut out = sheltered;
    // regex crate 无 lookaround——右边界一律消费式（post 捕获组）。
    // op 集含位运算（| &——varbinary 语料 0x41 | 0x7f... 实面）
    if !bytes_cols.is_empty() {
        let cols_pat = bytes_cols
            .iter()
            .map(|c| regex::escape(c))
            .collect::<Vec<_>>()
            .join("|");
        // ①-A col op 数字（pre 允 '('：函数参数位 hex(b+0)/conv(b+0,...) 实面）
        if let Ok(re) = Regex::new(&format!(
            r#"(?P<pre>^|[^\w.'"])(?P<c>{cols_pat})(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)(?P<n>\d+)"#
        )) {
            out = re
                .replace_all(&out, "${pre}BIN_TO_NUM(CAST(${c} AS TEXT))${mid}${n}")
                .into_owned();
        }
        // ①-B 数字 op col（右边界消费式：列名后须是空白/逗号/分号/右括/EOF）
        if let Ok(re) = Regex::new(&format!(
            r#"(?P<pre>^|[^\w.'"])(?P<n>\d+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)(?P<c>{cols_pat})(?P<post>[\s,;)]|$)"#
        )) {
            out = re
                .replace_all(&out, "${pre}${n}${mid}BIN_TO_NUM(CAST(${c} AS TEXT))${post}")
                .into_owned();
        }
        // ③ Bytes 列位运算 atom 对 → bytes_bitop（49R-🟠-17）：MySQL
        // VARBINARY 的 & | ^ 按字节运算产 VARBINARY（数值化反而错），
        // 与 ① 的数值化桥是**不同语义面**——位运算符走本规则。
        // atom = bytes 列（hex() 取值）| 0xHEX | b'01*'（互为对侧）。
        // op 码：& → 0，| → 1，^ → 2。
        if let Ok(re) = Regex::new(&format!(
            r#"(?P<pre>^|[^\w.'",;)])(?P<a1>NULL|{cols_pat}|0x[0-9a-fA-F]+|0[bB][01]+|[bB]'[01]*')(?P<mid>\s*[|^&]\s*)(?P<a2>NULL|{cols_pat}|0x[0-9a-fA-F]+|0[bB][01]+|[bB]'[01]*')(?P<post>[\s,;)]|$)"#
        )) {
            out = re
                .replace_all(&out, |c: &regex::Captures| {
                    let wrap = |atom: &str| -> String {
                        if atom.eq_ignore_ascii_case("NULL") {
                            "NULL".to_string()
                        } else if let Some(h) = atom.strip_prefix("0x").or_else(|| atom.strip_prefix("0X")) {
                            format!("'{}'", h.to_lowercase())
                        } else if let Some(bits) = atom.strip_prefix("0b").or_else(|| atom.strip_prefix("0B")) {
                            let v = u64::from_str_radix(bits, 2).unwrap_or(0);
                            format!("'{:x}'", v)
                        } else if let Some(rest) = atom
                            .strip_prefix("b'")
                            .or_else(|| atom.strip_prefix("B'"))
                            .and_then(|r| r.strip_suffix('\''))
                        {
                            // 位串 atom：bit 值 → hex 串（每 4 位一 nibble，左补零）
                            let v = u64::from_str_radix(if rest.is_empty() { "0" } else { rest }, 2)
                                .unwrap_or(0);
                            format!("'{:x}'", v)
                        } else {
                            // bytes 列：hex() 取值
                            format!("hex({atom})")
                        }
                    };
                    let opc = match c.name("mid").map(|m| m.as_str().trim()).unwrap_or("") {
                        "&" => "0",
                        "|" => "1",
                        _ => "2",
                    };
                    format!(
                        "{}bytes_bitop({}, {}, {}){}",
                        &c["pre"],
                        wrap(&c["a1"]),
                        wrap(&c["a2"]),
                        opc,
                        c.name("post").map(|m| m.as_str()).unwrap_or("")
                    )
                })
                .into_owned();
        }
        // ③'' 一元位非 `~atom`（plan62 F-02①）：DF 55 无 BitwiseNot 一元
        //（"Unsupported SQL unary operator BitwiseNot" 15 条 + Bytes 列
        // `~vbin` coercion 实面）。atom 分域改写：
        // - Bytes 列 / 0xHEX / b'位串' / X'hex' → bytes_bitnot('<hex>')
        //   （VARBINARY 按字节取反，与 ③ atom 对同语义面）；
        // - 整数字面量 → bit_not(n)（i64 域取反）。
        // 负向词边界防误吃：`a~b` 的波浪线在其他语境（正则匹配符）不存在
        // 于本 SQL 面；`~` 前是词字符时（如 `a~`）MySQL 语义也是位非，但
        // 为保守只放开「行首/非词字符后」的 `~`。
        if let Ok(re) = Regex::new(&format!(
            r#"(?P<pre>^|[^\w.'"])[~](?P<atom>0x[0-9a-fA-F]+|0[bB][01]+|[bB]'[01]*'|[xX]'[0-9a-fA-F]*'|{cols_pat}|\d+)"#
        )) {
            out = re
                .replace_all(&out, |c: &regex::Captures| {
                    let atom = &c["atom"];
                    let target = if atom.eq_ignore_ascii_case("NULL") {
                        return format!("{}NULL", &c["pre"]);
                    } else if let Some(h) = atom.strip_prefix("0x").or_else(|| atom.strip_prefix("0X")) {
                        format!("bytes_bitnot('{}')", h.to_lowercase())
                    } else if let Some(bits) = atom.strip_prefix("0b").or_else(|| atom.strip_prefix("0B")) {
                        let v = u64::from_str_radix(bits, 2).unwrap_or(0);
                        format!("bytes_bitnot('{:x}')", v)
                    } else if let Some(rest) = atom
                        .strip_prefix("b'")
                        .or_else(|| atom.strip_prefix("B'"))
                        .and_then(|r| r.strip_suffix('\''))
                    {
                        let v = u64::from_str_radix(if rest.is_empty() { "0" } else { rest }, 2)
                            .unwrap_or(0);
                        format!("bytes_bitnot('{:x}')", v)
                    } else if atom.starts_with('x') || atom.starts_with('X') {
                        let h = atom
                            .strip_prefix("X'")
                            .or_else(|| atom.strip_prefix("x'"))
                            .and_then(|r| r.strip_suffix('\''))
                            .unwrap_or("");
                        format!("bytes_bitnot('{}')", h.to_lowercase())
                    } else if bytes_cols.iter().any(|col| col == atom) {
                        format!("bytes_bitnot(hex({atom}))")
                    } else {
                        // 整数字面量（\d+ 命中）
                        format!("bit_not({atom})")
                    };
                    format!("{}{}", &c["pre"], target)
                })
                .into_owned();
        }
    }
    // ③''' 一元位非通用形态（Bytes 列语境之外：`~5` / `~(1+1)` / `~col`
    // 任意非 Bytes 列标识符——func_op.slt `~` 面与 parser_precedence 组合面）。
    // 标识符版保守限定「无 Bytes 语境时」也可走 bit_not（整型列的位非）；
    // Bytes 列已在 ③'' 覆盖（bytes_cols 非空时先跑），此处兜剩余。
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"])[~](?P<atom>\d+|[a-zA-Z_][a-zA-Z0-9_]*)"#,
    ) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                let atom = &c["atom"];
                if atom.chars().all(|ch| ch.is_ascii_digit()) {
                    format!("{}bit_not({})", &c["pre"], atom)
                } else {
                    // 整型列位非（Int64 域；Bytes 列已在 ③'' 先行改写，
                    // 走不到这里）
                    format!("{}bit_not({})", &c["pre"], atom)
                }
            })
            .into_owned();
    }
    // ③' 字符串数值位运算（49R-🟠-17 的 `'12' | '12'`/`'12' | 1` 面）：
    // MySQL 位运算操作数字符串→数值（前缀解析 '12'→12），DF 字符串不参与
    // 位运算。改写 `'str' op X` → `('str'+0) op X`（+0 数值化——bit 值桥
    // 同款；仅纯数字前缀串；非位运算是另一病灶面不动）。在挖洞后跑：
    // 哨兵 \0BnZ\0 保护下的字面量不匹配（词字符集排除 \0），故需在回填
    // 后补跑一遍裸 'NNN' 形态——见函数尾 ⑥''。
    // ② 位串字面量（原始 b'...' 前缀形态——挂链位于位串改写之前，前缀
    // 区分 b'101'+0=5 与普通常量 '101'+0=101 的同形异义）。允空体（b''+0=0）
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"])(?P<n>\d+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)[bB]'(?P<b>[01]*)'"#,
    ) {
        out = re
            .replace_all(&out, r"${pre}${n}${mid}BIN_TO_NUM('${b}')")
            .into_owned();
    }
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"])[bB]'(?P<b>[01]*)'(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)(?P<n>\d+)"#,
    ) {
        out = re
            .replace_all(&out, r"${pre}BIN_TO_NUM('${b}')${mid}${n}")
            .into_owned();
    }
    // ④ 十六进制串字面量（X'ffff'+0=65535）：CONV(h,16,10) 已注册（fn_tail），
    // 返回 Utf8 需再 CAST BIGINT 参与算术。空体/64 位满溢出 → NULL（方言差边缘）
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"])(?P<n>\d+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)[xX]'(?P<h>[0-9a-fA-F]*)'"#,
    ) {
        out = re
            .replace_all(&out, r"${pre}${n}${mid}CAST(CONV('${h}',16,10) AS BIGINT)")
            .into_owned();
    }
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"])[xX]'(?P<h>[0-9a-fA-F]*)'(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)(?P<n>\d+)"#,
    ) {
        out = re
            .replace_all(&out, r"${pre}CAST(CONV('${h}',16,10) AS BIGINT)${mid}${n}")
            .into_owned();
    }
    // ⑤ 0x 前缀十六进制整数字面量（0x41+0=65；双边 0x41 | 0x7f...）。
    // 捕获组含 0x 前缀——替换回调手工剥离（CONV 要纯 hex 体）。
    // 顺序：双边先行（单边数字规则会把右侧 0x7f 的首 0 误当数字消费）
    for (pat, use_a, use_b) in [
        // (正则, 左侧是否 0x 组 a, 对侧形态："n"=数字 | "h2"=0x 组)
        (
            r#"(?P<pre>^|[^\w.'"])(?P<a>0x[0-9a-fA-F]+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)0x(?P<h2>[0-9a-fA-F]+)"#,
            true,
            "h2",
        ),
        (
            r#"(?P<pre>^|[^\w.'"])(?P<a>0x[0-9a-fA-F]+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)(?P<n>\d+)(?P<post>[^xX\w]|$)"#,
            true,
            "n",
        ),
        (
            r#"(?P<pre>^|[^\w.'"])(?P<n>\d+)(?P<mid>\s*(?:[+\-*/%]|<=|>=|<>|!=|=|<|>)\s*)0x(?P<h2>[0-9a-fA-F]+)"#,
            false,
            "h2",
        ),
    ] {
        if let Ok(re) = Regex::new(pat) {
            out = re
                .replace_all(&out, |c: &regex::Captures| {
                    let conv = |hex: &str| {
                        format!("CAST(CONV('{}',16,10) AS BIGINT)", hex)
                    };
                    let pre = c.name("pre").map(|m| m.as_str()).unwrap_or("");
                    let mid = c.name("mid").map(|m| m.as_str()).unwrap_or("");
                    let left = if use_a {
                        conv(c.name("a").map(|m| m.as_str()).unwrap_or("0x")
                            .trim_start_matches("0x"))
                    } else {
                        c.name("n").map(|m| m.as_str()).unwrap_or("0").to_string()
                    };
                    let right = match use_b {
                        "n" => c.name("n").map(|m| m.as_str()).unwrap_or("0").to_string(),
                        _ => conv(c.name("h2").map(|m| m.as_str()).unwrap_or("")),
                    };
                    let post = c.name("post").map(|m| m.as_str()).unwrap_or("");
                    format!("{pre}{left}{mid}{right}{post}")
                })
                .into_owned();
        }
    }
    // ⑥ 0b 前缀二进制整数字面量 → 十进制（MySQL 方言；sqlparser 不认 0b，
    // type_bit 769 `bin(0b11111111)` ParserError 实锤。任何位置的 0b[01]+
    // 都是位值整数，无条件替换不破坏语义——与算术紧邻无关，挂在文本桥
    // 内复用引号保护）。pre 消费式边界（regex 无 lookaround）。
    if let Ok(re) = Regex::new(r#"(?P<pre>^|[^\w.'"])(?P<x>0[bB])(?P<b>[01]+)(?P<post>[^\w]|$)"#) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                let v = i64::from_str_radix(&c["b"], 2).unwrap_or(0);
                format!("{}{}{}", &c["pre"], v, &c["post"])
            })
            .into_owned();
    }
    // ⑥' 0x 前缀十六进制整数字面量兜底 → CONV 化（链式位运算孤儿段：
    // `0xF0 | 0x0F | 0x55` 的第三段前缀是 `)` 不匹配 ⑤ 的算术紧邻形态。
    // 0xHEX 任何位置语义唯一（十六进制位值整数），兜底替换不破坏语义——
    // 同 ⑥ 0b 的论证。挂在 ⑤ 单边之后、⑦ 回填之前（已被 ⑤ 替换的形态
    // 不再含 0x 前缀）。
    if let Ok(re) = Regex::new(r#"(?P<pre>^|[^\w.'"])(?P<x>0x)(?P<h>[0-9a-fA-F]+)"#) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                format!(
                    "{}CAST(CONV('{}',16,10) AS BIGINT)",
                    &c["pre"],
                    c["h"].to_lowercase()
                )
            })
            .into_owned();
    }
    // ⑥''' concat 产物的字符串算术（`concat(...)+1`——MySQL 字符串算术：
    // '1'+1=2 数值前缀解析；DF concat 返回 Utf8 直接 + 报错。窄化：仅
    // concat 调用的 `)+op 数字` 尾部包 +0 数值化（词边界 + 括号配对粗扫：
    // 匹配 `)+数字` 且前方文本含 concat( —— varbinary.slt:7 唯一实面，
    // 其它函数返回类型各异不越权改写）。
    if let Ok(re) = Regex::new(
        r#"(?P<cc>concat\([^;]*\))(?P<mid>\s*[+\-]\s*)(?P<n>\d+)"#,
    ) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                format!(
                    "CAST({} AS BIGINT){}{}",
                    &c["cc"],
                    c.name("mid").map(|m| m.as_str()).unwrap_or(""),
                    &c["n"]
                )
            })
            .into_owned();
    }
    // ⑥'' 纯数字串参与位运算 → +0 数值化（'12' | '12' 面：MySQL 位运算
    // 字符串操作数按数值前缀解析；DF 拒绝字符串位运算）。**必须在 ⑦ 回填
    // 之后**才可见普通 'NNN'——故本块逻辑挪到回填之后执行（见下）。
    // ⑦ 回填字符串字面量
    if !lits.is_empty() {
        if let Ok(re) = Regex::new(r"\u{0}B(\d+)Z\u{0}") {
            out = re
                .replace_all(&out, |c: &regex::Captures| {
                    lits.get(c[1].parse::<usize>().unwrap_or(usize::MAX))
                        .cloned()
                        .unwrap_or_default()
                })
                .into_owned();
        }
    }
    // ⑥'' 纯数字串参与位运算 → +0 数值化（'12' | '12' / '12' | 1 面：
    // MySQL 位运算字符串操作数按数值前缀解析；DF 拒绝字符串位运算）。
    // **回填后**才可见普通 'NNN'；仅位运算符（| & ^）紧邻——算术的
    // '101'+0 是合法 MySQL 语义（字符串算术），不得动。
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"\d])(?P<a>'\d+')(?P<mid>\s*[|^&]\s*)(?P<b>\d+|'\d+'|CAST\(CONV\('[^']*',[^)]*\) AS BIGINT\))"#,
    ) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                let b = c["b"].trim_matches('\'');
                format!(
                    "{}CAST({} AS BIGINT){}{}",
                    &c["pre"],
                    c.name("a").map(|m| m.as_str()).unwrap_or(""),
                    c.name("mid").map(|m| m.as_str()).unwrap_or(""),
                    b
                )
            })
            .into_owned();
    }
    // 第三形态：数字 op 串（对称补全）
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"\d])(?P<a>\d+)(?P<mid>\s*[|^&]\s*)(?P<b>'\d+')"#,
    ) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                format!(
                    "{}{}{}CAST({} AS BIGINT)",
                    &c["pre"],
                    &c["a"],
                    c.name("mid").map(|m| m.as_str()).unwrap_or(""),
                    &c["b"]
                )
            })
            .into_owned();
    }
    // 第四形态：CAST(... AS char) 产 Utf8View 参与位运算（varbinary
    // 241/247/262 面：`CAST(b AS char) | 0x...` / `CAST(b AS char) << 1`——
    // DF 拒绝 Utf8View 位运算；MySQL 数值化语义）。
    // atom = 完整 CAST 调用（内部自带 AS char，可含 CAST-CONV-BIGINT 内层）；
    // 对侧 = 数字 / 另一 CAST char / CAST(CONV(...) AS BIGINT)（⑥' 产物）。
    if let Ok(re) = Regex::new(
        r#"(?P<pre>^|[^\w.'"\d])(?P<a>CAST\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*AS\s+char\))(?P<mid>\s*(?:[|^&]|<<|>>)\s*)(?P<b>\d+|CAST\((?:[^()]|\((?:[^()]|\([^()]*\))*\))*AS\s+char\)|CAST\(CONV\('[^']*',[^)]*\) AS BIGINT\))"#,
    ) {
        out = re
            .replace_all(&out, |c: &regex::Captures| {
                format!(
                    "{}CAST({} AS BIGINT){}{}",
                    &c["pre"],
                    &c["a"],
                    c.name("mid").map(|m| m.as_str()).unwrap_or(""),
                    &c["b"]
                )
            })
            .into_owned();
    }
    out
}
