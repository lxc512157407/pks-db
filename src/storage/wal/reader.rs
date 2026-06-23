use std::io;

use super::types::{WalEntry, WalOpType};

/// CRC32 校验（简化版，无外部依赖）
pub fn crc32(data: &[u8]) -> u32 {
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
        let record_len = match self.read_record_len() {
            Ok(len) => len,
            Err(e) => return Some(Err(e)),
        };
        let end = self.pos + record_len;
        let result = self.read_entry(end);
        if result.is_err() {
            self.pos = end.min(self.data.len());
        }
        Some(result)
    }
}

impl WalReader {
    fn invalid_data(msg: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, msg)
    }

    fn unexpected_eof(msg: &str) -> io::Error {
        io::Error::new(io::ErrorKind::UnexpectedEof, msg)
    }

    fn ensure_remaining(&self, end: usize, len: usize, msg: &str) -> io::Result<()> {
        if self.pos.checked_add(len).is_some_and(|next| next <= end) {
            Ok(())
        } else {
            Err(Self::unexpected_eof(msg))
        }
    }

    /// 读取记录长度并推进位置
    fn read_record_len(&mut self) -> io::Result<usize> {
        let end = self.pos + 4;
        if end > self.data.len() {
            return Err(Self::unexpected_eof("WAL record length truncated"));
        }
        let record_len = u32::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ]) as usize;
        self.pos = end;
        if self.pos + record_len > self.data.len() {
            return Err(Self::unexpected_eof("WAL record truncated"));
        }
        Ok(record_len)
    }

    fn read_entry(&mut self, end: usize) -> io::Result<WalEntry> {
        let lsn = self.read_u64(end)?;
        let op = self.read_op(end)?;
        let table = self.read_table_string(end)?;
        let key = self.read_i64(end)?;
        let entry_data = self.read_data(end)?;
        let checksum = self.read_u32(end)?;
        self.validate_checksum(&entry_data, checksum)?;
        self.pos = end;
        Ok(WalEntry {
            lsn,
            op_type: op,
            table,
            key,
            data: entry_data,
            checksum,
        })
    }

    fn read_op(&mut self, end: usize) -> io::Result<WalOpType> {
        self.ensure_remaining(end, 1, "WAL op type truncated")?;
        let op = WalOpType::from_u8(self.data[self.pos])
            .ok_or_else(|| Self::invalid_data("invalid op type"))?;
        self.pos += 1;
        Ok(op)
    }

    /// 读取 u64 并推进位置
    fn read_u64(&mut self, end: usize) -> io::Result<u64> {
        self.ensure_remaining(end, 8, "WAL u64 field truncated")?;
        let val = u64::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
            self.data[self.pos + 4],
            self.data[self.pos + 5],
            self.data[self.pos + 6],
            self.data[self.pos + 7],
        ]);
        self.pos += 8;
        Ok(val)
    }

    /// 读取 i64 并推进位置
    fn read_i64(&mut self, end: usize) -> io::Result<i64> {
        self.ensure_remaining(end, 8, "WAL i64 field truncated")?;
        let val = i64::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
            self.data[self.pos + 4],
            self.data[self.pos + 5],
            self.data[self.pos + 6],
            self.data[self.pos + 7],
        ]);
        self.pos += 8;
        Ok(val)
    }

    /// 读取 u32 并推进位置
    fn read_u32(&mut self, end: usize) -> io::Result<u32> {
        self.ensure_remaining(end, 4, "WAL u32 field truncated")?;
        let val = u32::from_le_bytes([
            self.data[self.pos],
            self.data[self.pos + 1],
            self.data[self.pos + 2],
            self.data[self.pos + 3],
        ]);
        self.pos += 4;
        Ok(val)
    }

    /// 读取 table 字符串并推进位置
    fn read_table_string(&mut self, end: usize) -> io::Result<String> {
        self.ensure_remaining(end, 2, "WAL table length truncated")?;
        let table_len = u16::from_le_bytes([self.data[self.pos], self.data[self.pos + 1]]) as usize;
        self.pos += 2;
        self.ensure_remaining(end, table_len, "WAL table string truncated")?;
        let table = std::str::from_utf8(&self.data[self.pos..self.pos + table_len])
            .map_err(|e| Self::invalid_data(&format!("WAL table string invalid UTF-8: {}", e)))?
            .to_string();
        self.pos += table_len;
        Ok(table)
    }

    /// 读取 data 字段并推进位置
    fn read_data(&mut self, end: usize) -> io::Result<Vec<u8>> {
        let data_len = self.read_u32(end)? as usize;
        self.ensure_remaining(end, data_len, "WAL data field truncated")?;
        let data = self.data[self.pos..self.pos + data_len].to_vec();
        self.pos += data_len;
        Ok(data)
    }

    fn validate_checksum(&self, entry_data: &[u8], checksum: u32) -> io::Result<()> {
        if crc32(entry_data) == checksum {
            Ok(())
        } else {
            Err(Self::invalid_data("WAL checksum mismatch"))
        }
    }
}
