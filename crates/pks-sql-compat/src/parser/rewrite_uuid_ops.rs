//! plan71 三十：PG uuid SQL 面补全（tuplesort / uuid 语料）。DF 55 的
//! `SQLDataType::Uuid` 在 not_impl 列表（planner.rs:831）——`expr::uuid`
//! cast 直接 "Unsupported SQL type UUID"；FixedSizeBinary(16) 列与
//! `'…-…'` 字面量比较报 type_coercion（Utf8 vs Binary 无公共类型）。
//! 引擎侧 arrow_conv 已有 Uuid↔FixedSizeBinary(16) 列映射，DF 表达式面
//! 缺的只是**文本→16 字节**的构造。探针实锚可行链：
//!
//! ```text
//! arrow_cast(decode(replace(expr, '-', ''), 'hex'), 'FixedSizeBinary(16)')
//! ```
//!
//! 两刀：
//! ①`<expr>::uuid` / `CAST(<expr> AS uuid)` → 上述链（cast 前缀表达式
//!   由括号配对回扫确定边界；引号/注释感知）；
//! ②uuid 字面量比较右值改写：`= 'xxxxxxxx-xxxx-…'`（8-4-4-4-12 hex
//!   模式）→ 同链，使 Utf8 字面量与 FSB(16) 列同型可比较。
//!
//! 未命中零扰动；uuid 十六进制字面量 36 字符含 4 dash 的形态在语料中
//! 与普通文本几乎无碰撞（普通文本极少恰好 8-4-4-4-12 hex）。

/// 改写入口。未命中零扰动。
pub fn rewrite_uuid_ops(sql: &str) -> String {
    // 门=uuid/guid 语汇：uuid 字面量比较语句可无 "uuid" 字样（uuid.slt 用
    // guid_field 列名），GUID 也在门内（误命中零扰动——正则只认 8-4-4-4-12
    // hex 字面量，普通文本几乎不撞）。
    let up = sql.to_ascii_uppercase();
    if !up.contains("UUID") && !up.contains("GUID") {
        return sql.to_string();
    }
    let mut work = sql.to_string();
    let mut changed = false;
    // ① ::uuid / CAST(... AS uuid)
    loop {
        let w_up = work.to_ascii_uppercase();
        let Some(pos) = find_cast_uuid(&work, &w_up) else { break };
        work = replace_cast_uuid(&work, pos, &mut changed);
        if !changed {
            break;
        }
    }
    // ② uuid 字面量比较
    work = rewrite_uuid_literal_cmp(&work, &mut changed);
    if changed {
        work
    } else {
        sql.to_string()
    }
}

/// 找 `::uuid`（词边界）或 ` AS uuid`（CAST 形态）位置。返回：
/// `::uuid` → `::` 起点；` AS uuid` → `AS` 起点。
fn find_cast_uuid(work: &str, w_up: &str) -> Option<usize> {
    let b = w_up.as_bytes();
    // ::uuid：扫描 ':' 字符对
    let mut i = 0;
    while i + 6 <= b.len() {
        if b[i] == b':' && b[i + 1] == b':' && w_up[i..].starts_with("::UUID") {
            let after = i + 6;
            if after >= b.len() || !is_ident_byte(b[after]) {
                return Some(i);
            }
        }
        i += 1;
    }
    // ` AS uuid`（词边界）
    let mut i = 0;
    while i + 8 <= b.len() {
        if w_up[i..].starts_with(" AS UUID") {
            let after = i + 8;
            if after >= b.len() || !is_ident_byte(b[after]) {
                return Some(i + 1); // 指向 AS 的 A
            }
            i += 8;
            continue;
        }
        i += 1;
    }
    None
}

fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// 替换 `::uuid` / ` AS uuid`：回扫 cast 操作数边界并包 decode 链。
/// pos = `::` 起点或 `AS` 起点。
fn replace_cast_uuid(work: &str, pos: usize, changed: &mut bool) -> String {
    let b = work.as_bytes();
    let w_up = work.to_ascii_uppercase();
    let is_double_colon = w_up[pos..].starts_with("::UUID");
    // 操作数结束位置（不含 cast 标记）
    let operand_end = if is_double_colon {
        pos
    } else {
        // ` AS UUID`：operand 在 AS 前，剥 AS 前空白
        let mut e = pos;
        while e > 0 && b[e - 1].is_ascii_whitespace() {
            e -= 1;
        }
        e
    };
    let Some(operand_start) = scan_operand_start(b, operand_end) else {
        return work.to_string();
    };
    let operand = &work[operand_start..operand_end];
    let replacement = uuid_chain(operand);
    // 尾部：::uuid 后可能跟 `::text` 等；AS uuid 后可能跟 `)` —— 替换段 =
    // [operand_start, cast 标记尾]
    let cast_end = if is_double_colon {
        pos + 6
    } else {
        pos + 8
    };
    *changed = true;
    format!("{}{}{}", &work[..operand_start], replacement, &work[cast_end..])
}

/// uuid 构造链（expr 保持原文本）。
fn uuid_chain(expr: &str) -> String {
    format!(
        "arrow_cast(decode(replace({}, '-', ''), 'hex'), 'FixedSizeBinary(16)')",
        expr
    )
}

/// 回扫 cast 操作数起点：从末尾往前，括号配对 + 跳过字符串字面量，
/// 停在**顶层起点**（运算符/逗号/开头/左括号后的表达式起点）。
fn scan_operand_start(b: &[u8], end: usize) -> Option<usize> {
    if end == 0 {
        return None;
    }
    let mut i = end;
    let mut depth = 0i32;
    while i > 0 {
        let c = b[i - 1];
        match c {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth <= 0 {
                    // 到达包围左括号（depth 1→0 = 操作数自身的开括号；
                    // <0 = 更外层括号）——起点 = 该括号 + 1
                    return Some(i);
                }
            }
            0x27 => {
                // 字符串字面量：c 是**闭合**引号，回扫到最近的**开**引号
                //（'' 转义成对跳过）。旧"配对计数"逻辑把开引号当闭引号找
                // 对子——单引号字面量永远凑不满两个 → 走到 0（scan=None 实锚）。
                let mut j = i - 1;
                while j > 0 {
                    if b[j - 1] == 0x27 {
                        // '' 转义：再前一个也是引号则这对都是字面量内的引号
                        if j > 1 && b[j - 2] == 0x27 {
                            j -= 2;
                            continue;
                        }
                        j -= 1;
                        break;
                    }
                    j -= 1;
                }
                i = j;
                continue;
            }
            _ => {
                if depth == 0
                    && (c == b',' || c == b' ' || c == b'\t' || c == b'\n' || c == b'\r')
                {
                    // 顶层空白可能是运算符两侧：继续回扫判断前字符
                    // 简化：空白不终止（表达式可含空格），只在遇运算符边界终止
                    i -= 1;
                    continue;
                }
                if depth == 0 && (c == b'=' || c == b'<' || c == b'>') {
                    // 比较运算符边界（含 <>, <=, >= 的首字符）
                    return Some(i);
                }
            }
        }
        i -= 1;
    }
    if depth == 0 {
        Some(0)
    } else {
        None
    }
}

/// ②uuid 字面量比较：`<op> '8-4-4-4-12hex'` → `<op> arrow_cast(...)`。
/// 仅在语句含 uuid 语汇（上游已判）时扫描；op ∈ {=,<>,<,<=,>,>=}。
fn rewrite_uuid_literal_cmp(work: &str, changed: &mut bool) -> String {
    // 两种字面量形态：8-4-4-4-12 dashed 与 32-hex 无 dash（uuid.slt:76
    // 实锚 `<> '11111111111111111111111111111111'`）。语句级门（uuid/guid
    // 语汇）已窄化误命中面。
    let re = match regex::Regex::new(
        r"(<>|!=|<=|>=|=|<|>)\s*'([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}|[0-9a-fA-F]{32})'",
    ) {
        Ok(re) => re,
        Err(_) => return work.to_string(),
    };
    let out = re.replace_all(work, |caps: &regex::Captures| {
        let op = caps.get(1).unwrap().as_str();
        let lit = caps.get(2).unwrap().as_str();
        format!(
            "{} arrow_cast(decode('{}', 'hex'), 'FixedSizeBinary(16)')",
            op,
            lit.replace('-', "")
        )
    });
    if out != work {
        *changed = true;
    }
    out.to_string()
}

#[cfg(test)]
mod tests {
    use super::rewrite_uuid_ops;

    #[test]
    fn double_colon_cast() {
        let sql = "SELECT ('00000000-0000-0000-0000-'||to_char(g.i, 'fm000000000000'))::uuid FROM g";
        let out = rewrite_uuid_ops(sql);
        assert!(out.contains("arrow_cast(decode(replace("), "{out}");
        assert!(!out.contains("::uuid"), "{out}");
        assert!(out.contains("'FixedSizeBinary(16)'"), "{out}");
    }

    #[test]
    fn cast_as_form() {
        let sql = "SELECT CAST('11111111-1111-1111-1111-111111111111' AS uuid)";
        let out = rewrite_uuid_ops(sql);
        assert!(!out.to_ascii_uppercase().contains(" AS UUID"), "{out}");
        assert!(out.contains("decode"), "{out}");
    }

    #[test]
    fn literal_eq() {
        let sql = "SELECT COUNT(*) FROM guid1 WHERE guid_field = '11111111-1111-1111-1111-111111111111'";
        let out = rewrite_uuid_ops(sql);
        assert!(
            out.contains("= arrow_cast(decode('11111111111111111111111111111111', 'hex')"),
            "{out}"
        );
    }

    #[test]
    fn literal_eq_no_dash() {
        let sql = "SELECT COUNT(*) FROM guid1 WHERE guid_field <> '11111111111111111111111111111111'";
        let out = rewrite_uuid_ops(sql);
        assert!(out.contains("arrow_cast(decode('11111111111111111111111111111111'"), "{out}");
    }

    #[test]
    fn non_uuid_untouched() {
        let sql = "SELECT 'not-a-uuid-text' FROM t WHERE a = 'b'";
        assert_eq!(rewrite_uuid_ops(sql), sql);
    }

    #[test]
    fn no_uuid_word_untouched() {
        let sql = "SELECT 1::text";
        assert_eq!(rewrite_uuid_ops(sql), sql);
    }
}
