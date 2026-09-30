use super::*;
/// 提取二元操作的过滤器。
/// 右侧值无法提取（NULL/非常量）时返回 Err → 交 DataFusion 处理（正确处理 NULL 三值逻辑）。
///
/// 🔴 BATCH-13 第十批：MySQL 二进制族字面量（hex `0x41`/`X'42'`、位串 `b'1'`、
/// 带类型字符串 `DATE'..'`）在 **WHERE 里必须继续交 DataFusion**，尽管
/// extract_expr_value 现在能取出值。理由：DSQP 的过滤器是 JSON `$eq`，无法表达
/// 二进制串相等语义（`0xA1A1` 的两字节 vs 解码/兜底文本两种形态在不同路径
/// 不一致），而 DataFusion 原生按 HexStringLiteral 二进制语义比较。实测：放行
/// 后 `update t1 set name=.. where ujis=0xA1A1` 从 DataFusion（0 行静默成功）
/// 改走 DSQP（"No records matched" 报错），ctype_ujis_ucs2.slt 一类文件
/// 净增约 950 条 err（ok -700）——纯粹的路径回归，不是能力提升。
/// INSERT 路径不受此门约束（那边要的就是"别静默写 NULL"）。
pub fn extract_binary_op_filter(
    op: &BinaryOperator,
    right: &Expr,
) -> Result<(String, serde_json::Value), String> {
    let op_str = match op {
        BinaryOperator::Eq => "$eq",
        BinaryOperator::NotEq => "$ne",
        BinaryOperator::Lt => "$lt",
        BinaryOperator::Gt => "$gt",
        BinaryOperator::LtEq => "$lte",
        BinaryOperator::GtEq => "$gte",
        _ => return Err(format!("operator not yet supported: {:?}", op)),
    };

    if is_binary_family_literal(right) {
        return Err(pks_common::i18n::msg(
            "WHERE condition contains a MySQL binary-family literal, falling back to DataFusion",
            &[],
        ));
    }

    let value = extract_expr_value(right)?
        .ok_or_else(|| "WHERE 条件含 NULL 或非常量值，交 DataFusion 处理".to_string())?;
    Ok((op_str.to_string(), value))
}

/// WHERE 右侧是否为 MySQL 二进制族字面量（BATCH-13 第十批）：hex / 位串 /
/// 带类型字符串。这些的相等语义只有 DataFusion 原生 parser 能给对，
/// DSQP 的 JSON 过滤器表达不了——见 extract_binary_op_filter 注释。
pub(crate) fn is_binary_family_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Value(v) => matches!(
            v.value,
            sqlparser::ast::Value::HexStringLiteral(_)
                | sqlparser::ast::Value::SingleQuotedByteStringLiteral(_)
                | sqlparser::ast::Value::DoubleQuotedByteStringLiteral(_)
        ),
        Expr::TypedString(_) => true,
        _ => false,
    }
}

/// MySQL 十六进制字面量 `0x41` / `X'42'` 的hex 解码（BATCH-13 第十批）。
///
/// 正常路径：偶数位 hex → 字节串 → UTF-8 字符串（`0x41` → `"A"`）。
/// 兜底路径：奇数位 / 非 hex 字符 / 非 UTF-8 字节序列 → 原样返回hex 文本
/// （不猜二进制表示、不静默变 NULL——调用方拿到的永远是一个可存的值）。
pub(crate) fn decode_hex_literal(hex: &str) -> String {
    let cleaned: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.len() % 2 != 0 || cleaned.is_empty() {
        return cleaned;
    }
    let mut bytes = Vec::with_capacity(cleaned.len() / 2);
    let mut chars = cleaned.chars();
    while let (Some(h), Some(l)) = (chars.next(), chars.next()) {
        let byte = match (h.to_digit(16), l.to_digit(16)) {
            (Some(hi), Some(lo)) => (hi * 16 + lo) as u8,
            _ => return cleaned, // 非 hex 字符：兜底原文本
        };
        bytes.push(byte);
    }
    String::from_utf8(bytes).unwrap_or(cleaned)
}
