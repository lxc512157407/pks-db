//! pks-format: PAX v5 格式层参考实现（plan46 §7.9 产出）
//!
//! 分层定位（plan46 §4.7.3 边界）：本 crate 只描述盘上字节，不含引擎层语义。
//! 写算分离后计算节点只依赖本 crate 即可读 PAX 文件，不背 PaxBackend 写路径依赖树。
//! §7.9 纪律：从零实现——只依据 plan46 spec 文本，不 import 生产代码；本 crate 是
//! 生产解析器骨架的最小版本（保留并扩展，非一次性工具）。
//! 零外部依赖：CRC32 等自实现，不引第三方 crate（fuzzing 载体 + 开源前置）。

pub mod bloom;
pub mod constants;
pub mod error;
pub mod idx;
pub mod pax;
pub mod siphash;

pub use error::{PaxError, PaxResult};

use std::io::{self, Result as IoResult};

// ============================================================================
// 底层设施：字节游标 / varint / 位流读取器 / CRC32
// ============================================================================

/// 字节读取游标——所有解析器的底层抽象。
///
/// 布局紧凑性（spec §4.1.2）：全文件无对齐填充，解析器逐字节推进。
#[derive(Debug)]
pub struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn eof(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn read_u8(&mut self) -> IoResult<u8> {
        if self.pos >= self.data.len() {
            return Err(eof_err());
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Ok(b)
    }

    pub fn read_bytes(&mut self, n: usize) -> IoResult<&'a [u8]> {
        if self.remaining() < n {
            return Err(eof_err());
        }
        let ret = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(ret)
    }

    pub fn read_u16_le(&mut self) -> IoResult<u16> {
        Ok(u16::from_le_bytes(self.read_bytes(2)?.try_into().unwrap()))
    }

    pub fn read_u32_le(&mut self) -> IoResult<u32> {
        Ok(u32::from_le_bytes(self.read_bytes(4)?.try_into().unwrap()))
    }

    pub fn read_u64_le(&mut self) -> IoResult<u64> {
        Ok(u64::from_le_bytes(self.read_bytes(8)?.try_into().unwrap()))
    }

    pub fn read_i64_le(&mut self) -> IoResult<i64> {
        Ok(i64::from_le_bytes(self.read_bytes(8)?.try_into().unwrap()))
    }

    /// 读定宽 LE 整数按字节数（1/2/4/8/16），返回零扩展 u128——v4-fixed 数据区用
    pub fn read_uint_le(&mut self, width: usize) -> IoResult<u128> {
        let bytes = self.read_bytes(width)?;
        let mut v = 0u128;
        for (i, &b) in bytes.iter().enumerate() {
            v |= (b as u128) << (8 * i);
        }
        Ok(v)
    }
}

fn eof_err() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "unexpected end of file")
}

/// varint 解码（spec §4.3.0b：每字节 7 位数据 + 1 位继续位，LE 组装）。
///
/// 字节级示例：
/// ```text
/// 0x00            -> 0
/// 0x7F            -> 127
/// 0x80 0x01       -> 128
/// 0xFF 0x7F       -> 16383
/// 0x80 0x80 0x01  -> 16384
/// ```
/// 溢出（§7.9 点名歧义）：超过 5 字节仍无终止 = 溢出 u32，响亮报错。
pub fn read_varint_u32(cur: &mut Cursor) -> IoResult<u32> {
    let mut result = 0u32;
    for i in 0..5 {
        let b = cur.read_u8()?;
        result |= ((b & 0x7F) as u32) << (7 * i);
        if b & 0x80 == 0 {
            return Ok(result);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "varint exceeds u32 range (more than 5 continuation bytes)",
    ))
}

/// varint 编码（写侧）：u32 → 1-5 字节 LE 组（每字节 7 位数据 + bit7 继续位）。
/// 与 [`read_varint_u32`] 严格互逆；`varint_len` 可预估缓冲容量。
pub fn write_varint_u32(out: &mut Vec<u8>, v: u32) {
    let mut v = v;
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            break;
        }
        out.push(b | 0x80);
    }
}

/// varint 编码字节数（1-5）
pub fn varint_len(v: u32) -> usize {
    let mut n = 1;
    let mut v = v >> 7;
    while v != 0 {
        n += 1;
        v >>= 7;
    }
    n
}

/// 切片版 varint：返回 (值, 消费字节数)——调用方需要推进自身偏移时用这个
pub fn varint_u32_from_slice(data: &[u8]) -> IoResult<(u32, usize)> {
    let mut result = 0u32;
    for i in 0..5 {
        if i >= data.len() {
            return Err(eof_err());
        }
        let b = data[i];
        result |= ((b & 0x7F) as u32) << (7 * i);
        if b & 0x80 == 0 {
            return Ok((result, i + 1));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "varint exceeds u32 range (more than 5 continuation bytes)",
    ))
}

/// 位流读取器——FLOAT_XOR xorpacked / forbp packed 共用。
///
/// 语义（spec §4.3.1）：LSB-first 位序、跨字节连续、不补齐。
/// 流中第一个读出的位是结果的 bit0。
#[derive(Debug)]
pub struct BitReader<'a> {
    data: &'a [u8],
    byte_pos: usize,
    bit_pos: u8, // 0-7
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, byte_pos: 0, bit_pos: 0 }
    }

    /// 读 n 位（n ≤ 64），首读位进低位
    pub fn read_bits(&mut self, n: u8) -> IoResult<u64> {
        debug_assert!(n <= 64);
        let mut result = 0u64;
        let mut got: u8 = 0;
        while got < n {
            if self.byte_pos >= self.data.len() {
                return Err(eof_err());
            }
            let byte = self.data[self.byte_pos];
            let take = (8 - self.bit_pos).min(n - got);
            let mask: u8 = if take == 8 { 0xFF } else { ((1u16 << take) - 1) as u8 };
            let bits = (byte >> self.bit_pos) & mask;
            result |= (bits as u64) << got;
            got += take;
            self.bit_pos += take;
            if self.bit_pos == 8 {
                self.bit_pos = 0;
                self.byte_pos += 1;
            }
        }
        Ok(result)
    }

    pub fn bits_consumed(&self) -> u64 {
        (self.byte_pos as u64) * 8 + self.bit_pos as u64
    }
}

/// CRC32 自实现（IEEE 802.3 反射多项式 0xEDB88320）。
///
/// 字节级自检：`checksum(b"123456789") == 0xCBF43926`（标准检验向量）。
pub struct Crc32 {
    table: [u32; 256],
}

impl Crc32 {
    pub fn new() -> Self {
        const POLY: u32 = 0xEDB88320;
        let mut table = [0u32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let mut crc = i as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ POLY } else { crc >> 1 };
            }
            *slot = crc;
        }
        Self { table }
    }

    pub fn checksum(&self, data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &byte in data {
            let idx = ((crc ^ byte as u32) & 0xFF) as usize;
            crc = self.table[idx] ^ (crc >> 8);
        }
        !crc
    }
}

impl Default for Crc32 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_boundary_values() {
        let cases: &[(&[u8], u32)] = &[
            (&[0x00], 0),
            (&[0x7F], 127),
            (&[0x80, 0x01], 128),
            (&[0xFF, 0x7F], 16383),
            (&[0x80, 0x80, 0x01], 16384),
            (&[0xFF, 0xFF, 0xFF, 0xFF, 0x0F], u32::MAX),
        ];
        for (bytes, expect) in cases {
            let mut c = Cursor::new(bytes);
            assert_eq!(read_varint_u32(&mut c).unwrap(), *expect, "case {:?}", bytes);
            let (v, consumed) = varint_u32_from_slice(bytes).unwrap();
            assert_eq!(v, *expect);
            assert_eq!(consumed, bytes.len());
        }
    }

    #[test]
    fn varint_overflow_rejected_loudly() {
        // 6 个继续字节 = 溢出 u32，必须报错而非回绕
        let data = [0x80, 0x80, 0x80, 0x80, 0x80, 0x00];
        let mut c = Cursor::new(&data);
        assert!(read_varint_u32(&mut c).is_err());
    }

    #[test]
    fn bitreader_lsb_first_crosses_bytes() {
        // 两个值各 5 位：0b10110 (=22), 0b01100 (=12) 交错进 2 字节
        // 流：10110 01100 -> 字节0 = 0b01101101=0x6D? 手工排：
        // bit0..4 = 22 (10110 LSB-first: bit0=0,bit1=1,bit2=1,bit3=0,bit4=1)
        // bit5..9 = 12 (1100 LSB-first: bit5=0,bit6=0,bit7=1,bit8=1,bit9=0)
        // byte0 bits: 0 1 1 0 1 | 0 0 1 -> LSB->MSB = 0,1,1,0,1,0,0,1 = 0b10010110 = 0x96
        let data = [0x96, 0b01];
        let mut br = BitReader::new(&data);
        assert_eq!(br.read_bits(5).unwrap(), 22);
        assert_eq!(br.read_bits(5).unwrap(), 12);
    }

    #[test]
    fn crc32_known_vector() {
        assert_eq!(Crc32::new().checksum(b"123456789"), 0xCBF43926);
    }
}
