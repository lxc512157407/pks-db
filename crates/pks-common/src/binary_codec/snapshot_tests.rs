//! 核心值编解码字节快照回归（差距 #11：insta 机制在 pks-common 值编解码面落地）
//!
//! **为什么快照该落在这里**：`CompactValue → 字节` 是全库最底层的线格式——
//! 列式落盘、gRPC 序列化、有序比较（ZoneMap / 过滤下推）都建立在它之上。
//! 该编码刻意让「**字节序 == 数值序**」（i64/F64 走保序变换），一旦某个 tag
//! 或位变换被无意改动，功能测试大概率仍绿（编码/解码成对改动互相抵消），
//! 但排序语义会静默翻转、已落盘数据可能读错。快照把整张 **tag→字节** 表固化，
//! 任何位漂移都在 review 时显形。
//!
//! 口径：只快照**纯函数**输出字节，不引入 I/O / 时钟 / 随机源。
//! 首次运行生成 `snapshots/*.snap`（随源码提交）；有意变更线格式时用
//! `cargo insta review` 审核后再接受新基线。

use super::*;
use crate::value::{CompactValue, SmallStr};

/// 十六进制小写、空格分组——便于人眼核对 tag 与载荷边界。
fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect::<Vec<_>>()
        .join(" ")
}

fn enc(v: &CompactValue) -> String {
    let mut buf = Vec::new();
    encode_value_to_bytes(v, &mut buf);
    hex(&buf)
}

/// 保序 i64 编码的边界表：证明「字节序 == 数值序」这一核心不变式。
/// 期望：`i64::MIN → 0x0000…`、`0 → 0x8000…`、`i64::MAX → 0xFFFF…`。
#[test]
fn snapshot_encode_i64_ordered_boundaries() {
    let vals = [i64::MIN, -2, -1, 0, 1, 2, i64::MAX];
    let rendered = vals
        .iter()
        .map(|v| {
            let e = encode_i64_ordered(*v);
            format!("{:>20} -> 0x{:016x} (LE {})", v, e, hex(&e.to_le_bytes()))
        })
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!("encode_i64_ordered_boundaries", rendered);
}

/// 全变体 `tag → 字节` 表（`tag(1B) + 类型特定载荷`）。
///
/// tag 约定（见 `encoding.rs` 头注释）：
/// `0x00 Null / 0x01 Bool / 0x02 I64 / 0x03 U64 / 0x04 F64 / 0x05 String(含 SmallStr/Decimal) / Json`。
#[test]
fn snapshot_encode_value_tag_table() {
    let cases: Vec<(&str, CompactValue)> = vec![
        ("null", CompactValue::Null),
        ("bool_true", CompactValue::Bool(true)),
        ("bool_false", CompactValue::Bool(false)),
        ("i64_neg1", CompactValue::I64(-1)),
        ("u64_max", CompactValue::U64(u64::MAX)),
        ("f64_zero", CompactValue::F64(0.0)),
        ("f64_neg1p5", CompactValue::F64(-1.5)),
        ("f64_pos1p5", CompactValue::F64(1.5)),
        (
            "smallstr_hi",
            CompactValue::SmallStr(SmallStr::new("hi").expect("smallstr")),
        ),
        ("string_hello", CompactValue::String("hello".to_string())),
        ("decimal_250_00", CompactValue::Decimal128(25000, 2)),
        ("json_k1", CompactValue::Json(serde_json::json!({ "k": 1 }))),
    ];
    let rendered = cases
        .iter()
        .map(|(name, v)| format!("{:>16} : {}", name, enc(v)))
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!("encode_value_tag_table", rendered);
}

/// 负数/正数的 F64 保序变换：正数翻符号位、负数翻全部位（IEEE-754 total order）。
/// 该变换若被无意改动，排序仍"看着像对的"，只有边界值（±0、±min）会暴露——故单独固化。
#[test]
fn snapshot_encode_f64_total_order_boundaries() {
    let vals = [f64::NEG_INFINITY, -1.0, -0.0, 0.0, 1.0, f64::INFINITY];
    let rendered = vals
        .iter()
        .map(|v| format!("{:>8} : {}", v, enc(&CompactValue::F64(*v))))
        .collect::<Vec<_>>()
        .join("\n");
    insta::assert_snapshot!("encode_f64_total_order_boundaries", rendered);
}
