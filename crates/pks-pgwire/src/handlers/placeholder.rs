use super::*;
/// 统计 SQL 里的 `$N` 占位符个数（= 最大 N；PG 规定占位符编号从 1 连续）。
/// 字符串字面量内的 `$` 不算（'...' 跳过）。
///
/// 暴露为 pub 以供 fuzz target 直接验证（同 kmeans.rs 先例）。
///
/// 数字串解析在 65535 处封顶（Bind 帧参数计数是 Int16，PG 协议上限）：
/// 恶意客户端 Parse 帧带超长数字占位符（如 21 个 9）时，无封顶的
/// `n*10+d` 会溢出 usize（debug panic / release 畸变后
/// `vec![PgType::TEXT; n]` 巨额分配）——wire 可达面必须防御。
#[doc(hidden)]
pub fn count_placeholders(sql: &str) -> usize {
    /// Bind 帧参数计数协议上限（Int16 无符号域）
    const MAX_PLACEHOLDERS: usize = 65535;
    let mut max = 0usize;
    let mut in_str = false;
    let bytes: Vec<char> = sql.chars().collect();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            '\'' => in_str = !in_str,
            '$' if !in_str && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() => {
                let mut j = i + 1;
                let mut n = 0usize;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    // 封顶后 n ≤ 65535，n*10+9 ≤ 655359 恒不溢出；继续消费数字防截断误读
                    n = (n * 10 + bytes[j].to_digit(10).unwrap() as usize).min(MAX_PLACEHOLDERS);
                    j += 1;
                }
                max = max.max(n);
                i = j;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    max
}

/// 把 `$1`、`$2`… 占位符替换为 Bind 参数的字面量。
///
/// Bind 参数格式由 portal.parameter_format 决定：
/// - `UnifiedText`：值即 PG 文本表示（int "1"、bool "t"、float "1.5"）
/// - `UnifiedBinary`/`Individual`：PG 二进制编码（psycopg 对 int/float 默认
///   binary——实测 `WHERE id = %s` 传 `(1,)` 时字节为大端 i64）
///
/// 本函数按二进制启发式解码：长度 2/4/8 的纯数值大端、长度 1 的 bool 单字节、
/// 其余按 UTF-8 文本。数值与 bool 解码为裸字面量（不加引号），文本加引号
/// 转义（单引号/反斜杠翻倍）。NULL 参数（None）→ `NULL`。
///
/// 注：v1 文本代入方案（pgwire 面只读 SELECT，代入面窄）；参数类型感知
/// 依赖长度启发式——pgwire 0.40 的 get_parameter_types 返回空（v1 限制），
/// 无法拿到 OID 做精确解码，长度启发式覆盖 int2/int4/int8/float4/float8/bool/
/// text 的 PG 标准二进制宽度。
///
/// 暴露为 pub 以供 fuzz target 直接验证（同 kmeans.rs 先例）。
#[doc(hidden)]
pub fn substitute_placeholders(
    sql: &str,
    params: &[Option<::bytes::Bytes>],
    binary: bool,
) -> String {
    if params.is_empty() {
        return sql.to_string();
    }
    let mut out = sql.to_string();
    // 从大到小替换（防 $1 被 $11 的前缀误命中）
    for (i, p) in params.iter().enumerate().rev() {
        let literal = match p {
            None => "NULL".to_string(),
            Some(b) if binary => decode_binary_literal(b),
            Some(b) => {
                let text = String::from_utf8_lossy(b);
                let escaped = text.replace('\\', "\\\\").replace('\'', "''");
                format!("'{escaped}'")
            }
        };
        out = out.replace(&format!("${}", i + 1), &literal);
    }
    out
}

/// PG 二进制格式参数 → SQL 字面量（长度启发式，见 substitute_placeholders 文档）。
///
/// 暴露为 pub 以供 fuzz target 直接验证（同 kmeans.rs 先例）。
#[doc(hidden)]
pub fn decode_binary_literal(b: &[u8]) -> String {
    match b.len() {
        // bool：单字节 0x01/0x00（PG 二进制 bool）
        1 if b[0] == 0 || b[0] == 1 => (b[0] == 1).to_string(),
        // int2（i16 大端）
        2 => i16::from_be_bytes([b[0], b[1]]).to_string(),
        // int4（i32 大端）——与 float4 宽度同，数值上下文按 int 解
        //（float4 参数驱动极少单独用；若值是合法 int 字面量且语义为列比较，
        //  Arrow 会做 int→float 隐式提升，安全）
        4 => i32::from_be_bytes([b[0], b[1], b[2], b[3]]).to_string(),
        // int8（i64 大端）——psycopg int 参数主路径
        8 => {
            // 先按 i64；若驱动传的是 float8（IEEE 大端），i64 解释会是天文数字
            // 仍可被 Arrow cast 回 float——但更稳：检测 float8 可读域直接解 float
            let v = i64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
            let f = f64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
            // float8 的有限域若解释成 i64 超出 ±2^53 之外且 float 解释是"整齐"值
            //（如 1.5/-0.125），优先 float 字面量。
            // v.abs() 在 i64::MIN 溢出 panic（wire 可达：Bind 二进制参数 0x8000..00），
            // 用无溢出比较（saturating_abs）
            if v.saturating_abs() > (1i64 << 53) && f.is_finite() && f != 0.0 && (f * 1e6).fract() == 0.0 {
                format!("{f}")
            } else {
                v.to_string()
            }
        }
        // 其余（text/varchar/bytea 不会走 binary 启发式——驱动对文本类用文本格式）：
        // 按 UTF-8 文本转义
        _ => {
            let text = String::from_utf8_lossy(b);
            let escaped = text.replace('\\', "\\\\").replace('\'', "''");
            format!("'{escaped}'")
        }
    }
}

