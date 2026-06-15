use std::io;

use super::types::{WalEntry, WalOpType};

/// CRC32 校验（简化版，无外部依赖）
pub(super) fn crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFFFFFF;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB88320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// WAL 读取器（用于恢复）
pub struct WalReader {
    data: Vec<u8>,
    pos: usize,
}

impl WalReader {
    /// 从文件读取 WAL
    pub fn open(path: &std::path::Path) -> io::Result<Self> {
        let data = std::fs::read(path)?;
        Ok(Self { data, pos: 0 })
    }

    /// 从内存读取 WAL
    pub fn from_bytes(data: Vec<u8>) -> Self {
        Self { data, pos: 0 }
    }
}

impl Iterator for WalReader {
    type Item = io::Result<WalEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos + 4 > self.data.len() {
            return None;
        }

        let record_len = self.read_record_len()?;
        let end = self.pos + record_len;

        let lsn = self.read_u64();
        let op = match WalOpType::from_u8(self.data[self.pos]) {
            Some(t) => t,
            None => {
                return Some(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid op type",
                )));
            }
        };
        self.pos += 1;

        let table = self.read_table_string();
        let key = self.read_i64();
        let entry_data = self.read_data();
        let checksum = self.read_u32();

        // 校验
        if crc32(&entry_data) != checksum {
            return Some(Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "WAL checksum mismatch",
            )));
        }

        debug_assert_eq!(self.pos, end);

        Some(Ok(WalEntry {
            lsn,
            op_type: op,
            table,
            key,
            data: entry_data,
            checksum,
        }))
    }
}

impl WalReader {
    /// 读取记录长度并推进位置
    fn read_record_len(&mut self) -> Option<usize> {
        let record_len =
            u32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap()) as usize;
        self.pos += 4;

        if self.pos + record_len > self.data.len() {
            return Some(Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "WAL record truncated",
            )))
            .transpose()
            .ok()
            .flatten();
        }

        Some(record_len)
    }

    /// 读取 u64 并推进位置
    fn read_u64(&mut self) -> u64 {
        let val = u64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        val
    }

    /// 读取 i64 并推进位置
    fn read_i64(&mut self) -> i64 {
        let val = i64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
        self.pos += 8;
        val
    }

    /// 读取 u32 并推进位置
    fn read_u32(&mut self) -> u32 {
        let val = u32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap());
        self.pos += 4;
        val
    }

    /// 读取 table 字符串并推进位置
    fn read_table_string(&mut self) -> String {
        let table_len =
            u16::from_le_bytes(self.data[self.pos..self.pos + 2].try_into().unwrap()) as usize;
        self.pos += 2;
        let table = String::from_utf8_lossy(&self.data[self.pos..self.pos + table_len]).to_string();
        self.pos += table_len;
        table
    }

    /// 读取 data 字段并推进位置
    fn read_data(&mut self) -> Vec<u8> {
        let data_len =
            u32::from_le_bytes(self.data[self.pos..self.pos + 4].try_into().unwrap()) as usize;
        self.pos += 4;
        let data = self.data[self.pos..self.pos + data_len].to_vec();
        self.pos += data_len;
        data
    }
}
