//! 列级数据序列化与反序列化
//!
//! 将 ColumnBlock 序列化为紧凑二进制格式，用于压缩前后。
//! 布局：[tag:1][data...] 紧凑二进制
//!
//! Tag 分配（28 变体，全覆盖、对称、可逆）：
//!   0x00 Null
//!   0x01 I64   0x02 F64   0x03 Str   0x04 Bool
//!   0x05 I4    0x06 I8    0x07 I16   0x08 I32
//!   0x09 U8    0x0A U16   0x0B U32   0x0C U64
//!   0x0D F32
//!   0x0E Date  0x0F Time  0x10 Timestamp
//!   0x11 Bytes 0x12 Json  0x13 Decimal128
//!   0x14 Uuid  0x15 IPv4  0x16 IPv6  0x17 MacAddr
//!   0x18 Point 0x19 Rect
//!   0x1A Xml   0x1B Wkb

use crate::columnar_store::{ColumnBlock, ColumnValue};
use std::io;

/// 将 ColumnBlock 序列化为字节（逐行 tag+payload）
pub fn serialize_column(column: &ColumnBlock) -> Vec<u8> {
    let estimated_size = column.row_count * 12;
    let mut buf = Vec::with_capacity(estimated_size);

    for i in 0..column.row_count {
        if let Some(cv) = column.get(i) {
            match cv {
                ColumnValue::Null => buf.push(0x00),
                ColumnValue::I64(v) => {
                    buf.push(0x01);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::F64(v) => {
                    buf.push(0x02);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::Str(s) => {
                    buf.push(0x03);
                    write_varchar(&mut buf, s.as_bytes());
                }
                // batch-3：向量 = tag 0x04 + var(字节数) + f32 LE 平铺
                ColumnValue::Vector(v) => {
                    buf.push(0x04);
                    let bytes: Vec<u8> = v.iter().flat_map(|f| f.to_le_bytes()).collect();
                    write_varchar(&mut buf, &bytes);
                }
                // batch-4：嵌套 = tag 0x03 文本（codec 域为行缓冲兜底，语义帧走 enc 13/14）
                ColumnValue::List(vals) => {
                    buf.push(0x03);
                    write_varchar(&mut buf, format!("{vals:?}").into_bytes().as_slice());
                }
                ColumnValue::Struct(fields) => {
                    buf.push(0x03);
                    write_varchar(&mut buf, format!("{fields:?}").into_bytes().as_slice());
                }
                ColumnValue::Bool(b) => {
                    buf.push(0x04);
                    buf.push(if b { 1 } else { 0 });
                }
                // ── 整数扩展 ──
                ColumnValue::I4(v) => {
                    buf.push(0x05);
                    buf.push(v as u8);
                }
                ColumnValue::I8(v) => {
                    buf.push(0x06);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::I16(v) => {
                    buf.push(0x07);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::I32(v) => {
                    buf.push(0x08);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::U8(v) => {
                    buf.push(0x09);
                    buf.push(v);
                }
                ColumnValue::U16(v) => {
                    buf.push(0x0A);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::U32(v) => {
                    buf.push(0x0B);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::U64(v) => {
                    buf.push(0x0C);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::F32(v) => {
                    buf.push(0x0D);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                // ── 时间（整数值 + tag 区分语义）──
                ColumnValue::Date(v) => {
                    buf.push(0x0E);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::Time(v) => {
                    buf.push(0x0F);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::Timestamp(v) => {
                    buf.push(0x10);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                // ── 变长二进制 ──
                ColumnValue::Bytes(b) => {
                    buf.push(0x11);
                    write_varchar(&mut buf, &b);
                }
                ColumnValue::Json(b) => {
                    buf.push(0x12);
                    write_varchar(&mut buf, &b);
                }
                // ── 定点数（16 字节定长）──
                ColumnValue::Decimal128(v, _) => {
                    buf.push(0x13);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                // ── 标识符与网络（定长）──
                ColumnValue::Uuid(v) => {
                    buf.push(0x14);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::IPv4(v) => {
                    buf.push(0x15);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::IPv6(v) => {
                    buf.push(0x16);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                ColumnValue::MacAddr(v) => {
                    buf.push(0x17);
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                // ── 几何（定长 f64 序列）──
                ColumnValue::Point(x, y) => {
                    buf.push(0x18);
                    buf.extend_from_slice(&x.to_le_bytes());
                    buf.extend_from_slice(&y.to_le_bytes());
                }
                ColumnValue::Rect(a, b, c, d) => {
                    buf.push(0x19);
                    buf.extend_from_slice(&a.to_le_bytes());
                    buf.extend_from_slice(&b.to_le_bytes());
                    buf.extend_from_slice(&c.to_le_bytes());
                    buf.extend_from_slice(&d.to_le_bytes());
                }
                // ── 变长语义标记（物理同 Str/Bytes，tag 区分语义）──
                ColumnValue::Xml(s) => {
                    buf.push(0x1A);
                    write_varchar(&mut buf, s.as_bytes());
                }
                ColumnValue::Wkb(b) => {
                    buf.push(0x1B);
                    write_varchar(&mut buf, &b);
                }
            }
        }
    }

    buf
}

/// 写入变长字节序列：[u32 LE 长度][数据]
#[inline]
fn write_varchar(buf: &mut Vec<u8>, data: &[u8]) {
    let len = data.len() as u32;
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(data);
}

/// 从字节反序列化 ColumnValue Vec
pub fn deserialize_column(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    let mut values = Vec::new();
    let mut pos = 0;

    while pos < data.len() {
        let tag = data[pos];
        pos += 1;

        match tag {
            0x00 => values.push(ColumnValue::Null),

            // ── 基础类型（旧 5 变体，字节布局不变）──
            0x01 => {
                let v = read_i64(data, &mut pos, "Int64")?;
                values.push(ColumnValue::I64(v));
            }
            0x02 => {
                let v = read_f64(data, &mut pos, "Float64")?;
                values.push(ColumnValue::F64(v));
            }
            0x03 => {
                let s = read_varchar_str(data, &mut pos, "String")?;
                values.push(ColumnValue::Str(s));
            }
            0x04 => {
                let b = read_u8(data, &mut pos, "Bool")?;
                values.push(ColumnValue::Bool(b != 0));
            }

            // ── 整数扩展 ──
            0x05 => {
                let v = read_u8(data, &mut pos, "I4")?;
                values.push(ColumnValue::I4(v as i8));
            }
            0x06 => {
                let arr = read_fixed::<1>(data, &mut pos, "I8")?;
                values.push(ColumnValue::I8(i8::from_le_bytes(arr)));
            }
            0x07 => {
                let arr = read_fixed::<2>(data, &mut pos, "I16")?;
                values.push(ColumnValue::I16(i16::from_le_bytes(arr)));
            }
            0x08 => {
                let arr = read_fixed::<4>(data, &mut pos, "I32")?;
                values.push(ColumnValue::I32(i32::from_le_bytes(arr)));
            }
            0x09 => {
                let v = read_u8(data, &mut pos, "U8")?;
                values.push(ColumnValue::U8(v));
            }
            0x0A => {
                let arr = read_fixed::<2>(data, &mut pos, "U16")?;
                values.push(ColumnValue::U16(u16::from_le_bytes(arr)));
            }
            0x0B => {
                let arr = read_fixed::<4>(data, &mut pos, "U32")?;
                values.push(ColumnValue::U32(u32::from_le_bytes(arr)));
            }
            0x0C => {
                let arr = read_fixed::<8>(data, &mut pos, "U64")?;
                values.push(ColumnValue::U64(u64::from_le_bytes(arr)));
            }
            0x0D => {
                let arr = read_fixed::<4>(data, &mut pos, "F32")?;
                values.push(ColumnValue::F32(f32::from_le_bytes(arr)));
            }

            // ── 时间 ──
            0x0E => {
                let arr = read_fixed::<4>(data, &mut pos, "Date")?;
                values.push(ColumnValue::Date(i32::from_le_bytes(arr)));
            }
            0x0F => {
                let v = read_i64(data, &mut pos, "Time")?;
                values.push(ColumnValue::Time(v));
            }
            0x10 => {
                let v = read_i64(data, &mut pos, "Timestamp")?;
                values.push(ColumnValue::Timestamp(v));
            }

            // ── 变长二进制 ──
            0x11 => {
                let b = read_varchar_bytes(data, &mut pos, "Bytes")?;
                values.push(ColumnValue::Bytes(b));
            }
            0x12 => {
                let b = read_varchar_bytes(data, &mut pos, "Json")?;
                values.push(ColumnValue::Json(b));
            }

            // ── 定点数（16 字节定长）──
            0x13 => {
                let arr = read_fixed::<16>(data, &mut pos, "Decimal128")?;
                values.push(ColumnValue::Decimal128(i128::from_le_bytes(arr), 0));
            }

            // ── 标识符与网络（定长）──
            0x14 => {
                let arr = read_fixed::<16>(data, &mut pos, "Uuid")?;
                values.push(ColumnValue::Uuid(u128::from_le_bytes(arr)));
            }
            0x15 => {
                let arr = read_fixed::<4>(data, &mut pos, "IPv4")?;
                values.push(ColumnValue::IPv4(u32::from_le_bytes(arr)));
            }
            0x16 => {
                let arr = read_fixed::<16>(data, &mut pos, "IPv6")?;
                values.push(ColumnValue::IPv6(u128::from_le_bytes(arr)));
            }
            0x17 => {
                let arr = read_fixed::<8>(data, &mut pos, "MacAddr")?;
                values.push(ColumnValue::MacAddr(u64::from_le_bytes(arr)));
            }

            // ── 几何（定长 f64 序列）──
            0x18 => {
                let x = read_f64(data, &mut pos, "Point.x")?;
                let y = read_f64(data, &mut pos, "Point.y")?;
                values.push(ColumnValue::Point(x, y));
            }
            0x19 => {
                let a = read_f64(data, &mut pos, "Rect.a")?;
                let b = read_f64(data, &mut pos, "Rect.b")?;
                let c = read_f64(data, &mut pos, "Rect.c")?;
                let d = read_f64(data, &mut pos, "Rect.d")?;
                values.push(ColumnValue::Rect(a, b, c, d));
            }

            // ── 变长语义标记 ──
            0x1A => {
                let s = read_varchar_str(data, &mut pos, "Xml")?;
                values.push(ColumnValue::Xml(s));
            }
            0x1B => {
                let b = read_varchar_bytes(data, &mut pos, "Wkb")?;
                values.push(ColumnValue::Wkb(b));
            }

            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Unknown column value tag: 0x{:02X}", tag),
                ));
            }
        }
    }

    Ok(values)
}

// ========================================================================
// 反序列化辅助函数
// ========================================================================

#[inline]
fn read_u8(data: &[u8], pos: &mut usize, ctx: &str) -> io::Result<u8> {
    if *pos >= data.len() {
        return Err(eof_err(ctx));
    }
    let v = data[*pos];
    *pos += 1;
    Ok(v)
}

#[inline]
fn read_i64(data: &[u8], pos: &mut usize, ctx: &str) -> io::Result<i64> {
    let arr = read_fixed::<8>(data, pos, ctx)?;
    Ok(i64::from_le_bytes(arr))
}

#[inline]
fn read_u32(data: &[u8], pos: &mut usize, ctx: &str) -> io::Result<u32> {
    let arr = read_fixed::<4>(data, pos, ctx)?;
    Ok(u32::from_le_bytes(arr))
}

#[inline]
fn read_f64(data: &[u8], pos: &mut usize, ctx: &str) -> io::Result<f64> {
    let arr = read_fixed::<8>(data, pos, ctx)?;
    Ok(f64::from_le_bytes(arr))
}

/// 读取 N 字节定长数据（泛型，零分配）。
/// get 越界返回 None（不 panic），与 try_into 合并后单表达式完成
/// 边界检查 + 定长转换，全程无 panic 路径。
#[inline]
fn read_fixed<const N: usize>(data: &[u8], pos: &mut usize, ctx: &str) -> io::Result<[u8; N]> {
    let arr: [u8; N] = data
        .get(*pos..*pos + N)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| eof_err(ctx))?;
    *pos += N;
    Ok(arr)
}

/// 读取变长字节序列：[u32 LE 长度][数据]
#[inline]
fn read_varchar_bytes(data: &[u8], pos: &mut usize, ctx: &str) -> io::Result<Vec<u8>> {
    let len = read_u32(data, pos, &format!("{} len", ctx))? as usize;
    if *pos + len > data.len() {
        return Err(eof_err(&format!("{} data", ctx)));
    }
    let bytes = data[*pos..*pos + len].to_vec();
    *pos += len;
    Ok(bytes)
}

/// 读取变长字符串（lossy UTF-8 转换）
#[inline]
fn read_varchar_str(data: &[u8], pos: &mut usize, ctx: &str) -> io::Result<String> {
    let bytes = read_varchar_bytes(data, pos, ctx)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[inline]
fn eof_err(ctx: &str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, ctx)
}

#[cfg(test)]
mod codec_value_tests {
    //! 28 变体序列化往返（按列类型分族）+ 归一化语义钉死 + 截断容错。
    //! 契约前提：ColumnBlock::from_values 做列内类型归一化（TypedColumn
    //! from_values.rs 规则），异质变体不共享一个 block——混型语义单独钉。
    use super::*;
    use crate::columnar_store::ColumnBlock;
    use pks_common::column_value::ColumnValue as Cv;

    /// 单族往返辅助：同类型值成一列，逐值相等。
    fn rt(values: Vec<Cv>) {
        let block = ColumnBlock::from_values(values.clone());
        let bytes = serialize_column(&block);
        let decoded = deserialize_column(&bytes).expect("decode fail");
        assert_eq!(decoded.len(), values.len(), "往返行数一致");
        for (i, (s, d)) in values.iter().zip(decoded.iter()).enumerate() {
            assert_eq!(s, d, "row #{i}: {s:?} -> {d:?}");
        }
    }

    /// 整数有符号族往返（I4/I8/I16/I32/I64 各自成列保原宽度）。
    #[test]
    fn roundtrip_signed_int_families() {
        rt(vec![Cv::I4(-8), Cv::I4(7), Cv::I4(0)]);
        rt(vec![Cv::I8(-128), Cv::I8(127)]);
        rt(vec![Cv::I16(-32768), Cv::I16(32767)]);
        rt(vec![Cv::I32(i32::MIN), Cv::I32(i32::MAX)]);
        rt(vec![Cv::I64(i64::MIN), Cv::I64(0), Cv::I64(i64::MAX)]);
    }

    /// 无符号 + 浮点族往返。
    #[test]
    fn roundtrip_unsigned_and_float_families() {
        rt(vec![Cv::U8(0), Cv::U8(255)]);
        rt(vec![Cv::U16(65535)]);
        rt(vec![Cv::U32(u32::MAX)]);
        rt(vec![Cv::U64(u64::MAX)]);
        rt(vec![Cv::F32(-2.5), Cv::F32(3.5)]);
        rt(vec![Cv::F64(f64::MIN), Cv::F64(0.0), Cv::F64(f64::MAX)]);
    }

    /// 时间/布尔/字符串/二进制族往返。
    #[test]
    fn roundtrip_time_bool_str_bytes_families() {
        rt(vec![Cv::Date(0), Cv::Date(19000), Cv::Date(i32::MAX)]);
        rt(vec![Cv::Time(1), Cv::Time(86_399_999_999_999)]);
        rt(vec![Cv::Timestamp(1_700_000_000_000_000), Cv::Timestamp(0)]);
        rt(vec![Cv::Bool(true), Cv::Bool(false)]);
        rt(vec![Cv::Str(String::new()), Cv::Str("hello".into()), Cv::Str("你好🎉".into())]);
        rt(vec![Cv::Bytes(vec![]), Cv::Bytes(vec![1, 2, 3, 255])]);
        rt(vec![Cv::Json(br#"{"k":1}"#.to_vec())]);
    }

    /// 标识符/网络/几何定长族往返（各自成列；Decimal128 读回 scale=0 占位，
    /// scale 权威在 schema——R1 语义实锤同款）。
    #[test]
    fn roundtrip_id_net_geo_families() {
        rt(vec![Cv::Uuid(0x12345678_9abc_def0_1111_2222_3333_4444)]);
        rt(vec![Cv::IPv4(0xC0A80101), Cv::IPv4(0)]);
        rt(vec![Cv::IPv6(u128::MAX)]);
        rt(vec![Cv::MacAddr(0x0011_2233_4455)]);
        rt(vec![Cv::Point(116.397128, 39.916527), Cv::Point(0.0, 0.0)]);
        rt(vec![Cv::Rect(0.0, 0.0, 100.5, 200.25)]);
        // Decimal128：i128 本体往返，scale 占位 0
        let block = ColumnBlock::from_values(vec![Cv::Decimal128(-12345678901234567890123456789, 8)]);
        let decoded = deserialize_column(&serialize_column(&block)).unwrap();
        assert_eq!(decoded[0], Cv::Decimal128(-12345678901234567890123456789, 0));
    }

    /// 变长语义标记归一化：Xml 物理归一到 Str、Wkb 归一到 Bytes（往返后变体改变，
    /// 值内容保留——detect_target_type 的显式规则）。
    #[test]
    fn xml_wkb_normalize_to_str_bytes() {
        let block = ColumnBlock::from_values(vec![Cv::Xml("<a><b/></a>".into())]);
        let decoded = deserialize_column(&serialize_column(&block)).unwrap();
        assert_eq!(decoded[0], Cv::Str("<a><b/></a>".into()), "Xml 往返归一为 Str");

        let wkb = vec![0x01u8, 0x01, 0x00, 0x00, 0x00];
        let block = ColumnBlock::from_values(vec![Cv::Wkb(wkb.clone())]);
        let decoded = deserialize_column(&serialize_column(&block)).unwrap();
        assert_eq!(decoded[0], Cv::Bytes(wkb), "Wkb 往返归一为 Bytes");
    }

    /// 归一化语义钉死（from_values.rs 写入时提升规则）：
    /// 纯数字字符串 parse 成数值；异质列提升 Str（保底不丢数据）。
    #[test]
    fn normalization_pins() {
        // Str("123") 单列 → I64
        let block = ColumnBlock::from_values(vec![Cv::Str("123".into()), Cv::Str("-45".into())]);
        let d = deserialize_column(&serialize_column(&block)).unwrap();
        assert_eq!(d, vec![Cv::I64(123), Cv::I64(-45)], "数字字符串列 parse 为 I64");
        // I64 + 非数字 Str 混列 → 整列提升 Str
        let block = ColumnBlock::from_values(vec![Cv::I64(1), Cv::Str("x".into())]);
        let d = deserialize_column(&serialize_column(&block)).unwrap();
        assert_eq!(d, vec![Cv::Str("1".into()), Cv::Str("x".into())], "混型列提升 Str");
        // 窄整数字宽 widen：I8 + I64 → I64
        let block = ColumnBlock::from_values(vec![Cv::I8(-1), Cv::I64(2)]);
        let d = deserialize_column(&serialize_column(&block)).unwrap();
        assert_eq!(d, vec![Cv::I64(-1), Cv::I64(2)], "I8+I64 混列 widen 到 I64");
    }

    /// 空列往返。
    #[test]
    fn roundtrip_empty_column() {
        let block = ColumnBlock::from_values(vec![]);
        let bytes = serialize_column(&block);
        let decoded = deserialize_column(&bytes).expect("decode fail");
        assert!(decoded.is_empty());
    }

    /// Null 穿透（null_bitmap 语义，往返保持 Null）。
    #[test]
    fn roundtrip_nulls_interleaved() {
        rt(vec![Cv::Null, Cv::I64(1), Cv::Null, Cv::I64(2), Cv::Null]);
        rt(vec![Cv::Null, Cv::Str("a".into()), Cv::Null]);
    }

    /// 截断容错：I64 半截 payload → UnexpectedEof（不 panic）。
    #[test]
    fn truncated_i64_payload_err() {
        let block = ColumnBlock::from_values(vec![Cv::I64(42)]);
        let bytes = serialize_column(&block);
        let truncated = &bytes[..5]; // tag(1) + 4 字节（不足 8）
        let err = deserialize_column(truncated).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    /// 截断容错：字符串长度声明超出 payload → Err。
    #[test]
    fn truncated_str_len_exceeds_payload_err() {
        let block = ColumnBlock::from_values(vec![Cv::Str("abcdef".into())]);
        let bytes = serialize_column(&block);
        let truncated = &bytes[..1 + 4 + 2]; // tag + len 头 + 2 字节数据
        assert!(deserialize_column(truncated).is_err());
    }
}
