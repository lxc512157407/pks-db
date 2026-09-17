//! PKS-DB 操作层二进制编解码统一入口（铁律 1 + 铁律 14 智能适配器）。
//!
//! ## 设计目的
//! 将"操作层结构化序列化"（saga 日志 / config 层级 / schema 元数据）
//! 与底层 wire format 解耦：底层从已停维的 bincode 切换到 postcard，
//! 上层调用点不再直接接触第三方 crate，未来再换底层只动本文件。
//!
//! ## 为什么选 postcard（而非 rkyv / 自研）
//! - serde drop-in：13 个调用点几乎零改动，derive 一行不动
//! - wire format 已冻结（postcard 1.0+ 正式 spec，Mozilla 赞助）
//! - 嵌入式友好（no_std 原生、varint 更紧凑），与 PKS-DB 定位对齐
//! - 无 RUSTSEC 漏洞记录（对比 rkyv 0.7 的 RUSTSEC-2026-0001）
//!
//! ## 不在本模块的范围（重要）
//! KV value 的两种磁盘格式标识（FORMAT_BINCODE=0x01 / FORMAT_V2=0x02）
//! 属于 PKS-DB 双模式数据库特性（文档型 / 关系型），**不走本适配层**，
//! 它们由 `types.rs` / `fast_scan.rs` 的自研二进制编码处理。

use serde::{Serialize, de::DeserializeOwned};

use crate::error::{PksError, PksResult};

/// 序列化：把任意 serde 可序列化结构编码为二进制 Vec<u8>。
///
/// 用于操作层持久化（saga 日志条目写入、config 层级落盘、schema 元数据存储）。
/// 上层调用点应统一走本函数，禁止直接调 `postcard::` 或 `bincode::`。
pub fn serialize<T: Serialize>(value: &T) -> PksResult<Vec<u8>> {
    postcard::to_allocvec(value).map_err(PksError::from)
}

/// 反序列化：从完整字节切片还原一个结构。
///
/// 用于一次性整包解码（config 加载、schema 读取、saga 单条日志恢复）。
/// 若需流式"读一个值并返回消费字节数"，请用 [`deserialize_from_cursor`]。
pub fn deserialize<T: DeserializeOwned>(bytes: &[u8]) -> PksResult<T> {
    postcard::from_bytes(bytes).map_err(PksError::from)
}

/// 流式反序列化：从可能含多值的大缓冲读取首个值，同时返回消费的字节数。
///
/// 用于 saga journal 的"长度前缀 + 载荷"流式读取——postcard 用 varint
/// 自描述每个字段的长度，因此无需像 bincode 那样借助 `Cursor` 测量 position，
/// `take_from_bytes` 直接返回剩余切片，差值即为本次消费字节数。
pub fn deserialize_from_cursor<T: DeserializeOwned>(bytes: &[u8]) -> PksResult<(T, usize)> {
    let (value, rest) = postcard::take_from_bytes::<T>(bytes).map_err(PksError::from)?;
    // 消费字节数 = 原始长度 - 剩余长度（postcard varint 自描述，精确无误）
    let consumed = bytes.len() - rest.len();
    Ok((value, consumed))
}

// ────────────────── 覆盖测试（原零测试模块）──────────────────

#[cfg(test)]
mod pks_codec_tests {
    use super::*;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, Serialize, Deserialize, PartialEq)]
    struct Point {
        x: i32,
        y: i32,
        tag: String,
    }

    /// serialize/deserialize 往返
    #[test]
    fn roundtrip_struct() {
        let p = Point { x: -7, y: 1024, tag: "锚点".into() };
        let bytes = serialize(&p).expect("serialize");
        let back: Point = deserialize(&bytes).expect("deserialize");
        assert_eq!(back, p);
    }

    /// varint 紧凑性：小整数占 1 字节（i32=5 → varint 1B + 字符串）
    #[test]
    fn varint_compact_encoding() {
        let bytes = serialize(&5u32).expect("serialize");
        assert_eq!(bytes.len(), 1, "varint 小值单字节");
        assert_eq!(deserialize::<u32>(&bytes).unwrap(), 5);
    }

    /// deserialize 坏字节报错（不上抛 panic）
    #[test]
    fn deserialize_garbage_errors() {
        let result: PksResult<Point> = deserialize(&[0xFF, 0xFF, 0xFF]);
        assert!(result.is_err(), "坏输入应 Err 而非 panic");
    }

    /// deserialize_from_cursor：单值 + 消费字节数
    #[test]
    fn cursor_single_value_consumed() {
        let bytes = serialize(&300u32).unwrap();
        let (v, consumed): (u32, usize) = deserialize_from_cursor(&bytes).unwrap();
        assert_eq!(v, 300);
        assert_eq!(consumed, bytes.len(), "单值全消费");
    }

    /// deserialize_from_cursor：流式连续读两值（saga journal 长度前缀场景）
    #[test]
    fn cursor_streams_two_values() {
        let a = serialize(&7u16).unwrap();
        let b = serialize(&"后续".to_string()).unwrap();
        let mut buf = a.clone();
        buf.extend_from_slice(&b);

        let (v1, c1): (u16, usize) = deserialize_from_cursor(&buf).unwrap();
        assert_eq!(v1, 7);
        assert_eq!(c1, a.len());

        let (v2, c2): (String, usize) = deserialize_from_cursor(&buf[c1..]).unwrap();
        assert_eq!(v2, "后续");
        assert_eq!(c1 + c2, buf.len(), "两值消费恰为总长");
    }

    /// 空输入 cursor 报错
    #[test]
    fn cursor_empty_input_errors() {
        let r: PksResult<(u32, usize)> = deserialize_from_cursor(&[]);
        assert!(r.is_err());
    }
}
