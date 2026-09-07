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
