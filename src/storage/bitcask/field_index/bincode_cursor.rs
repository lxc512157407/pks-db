//! Bincode 二进制游标
//!
//! 手工实现 bincode v1 默认配置的序列化格式解码。
//! 变体 tag 用 u32 LE，string 长度用 u64 LE，array 长度用 u64 LE。
//!
//! ⚠️ 版本耦合警告
//! 如果升级 `bincode` crate 版本（如 v2），必须同步更新此解码器。
//! 建议在 Cargo.toml 中锁定 bincode 版本：`bincode = "~1.3"`

/// Bincode 格式流式读取游标
pub(super) struct BincodeCursor<'a> {
    pub(super) data: &'a [u8],
    pub(super) pos: usize,
}

impl<'a> BincodeCursor<'a> {
    #[inline]
    pub(super) fn read_u64(&mut self) -> Option<u64> {
        if self.pos + 8 > self.data.len() {
            return None;
        }
        let bytes = &self.data[self.pos..self.pos + 8];
        self.pos += 8;
        Some(u64::from_le_bytes(bytes.try_into().unwrap()))
    }

    #[inline]
    fn read_u32(&mut self) -> Option<u32> {
        if self.pos + 4 > self.data.len() {
            return None;
        }
        let bytes = &self.data[self.pos..self.pos + 4];
        self.pos += 4;
        Some(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    #[inline]
    fn read_u8(&mut self) -> Option<u8> {
        if self.pos >= self.data.len() {
            return None;
        }
        let b = self.data[self.pos];
        self.pos += 1;
        Some(b)
    }

    #[inline]
    fn read_f64(&mut self) -> Option<f64> {
        if self.pos + 8 > self.data.len() {
            return None;
        }
        let bytes = &self.data[self.pos..self.pos + 8];
        self.pos += 8;
        Some(f64::from_le_bytes(bytes.try_into().unwrap()))
    }

    pub(super) fn read_string(&mut self) -> Option<String> {
        let len = self.read_u64()? as usize;
        if self.pos + len > self.data.len() {
            return None;
        }
        let s = std::str::from_utf8(&self.data[self.pos..self.pos + len]).ok()?;
        self.pos += len;
        Some(s.to_string())
    }

    /// 跳过一个 BincodeValue 的字节（不分配）
    pub(super) fn skip_bincode_value(&mut self) -> bool {
        let Some(variant) = self.read_u32() else {
            return false;
        };
        match variant {
            0 => true,                     // Null
            1 => self.read_u8().is_some(), // Bool (1 byte)
            2 => {
                self.pos += 8;
                self.pos <= self.data.len()
            } // I64
            3 => {
                self.pos += 8;
                self.pos <= self.data.len()
            } // U64
            4 => {
                self.pos += 8;
                self.pos <= self.data.len()
            } // F64
            5 => {
                // String
                let Some(len) = self.read_u64() else {
                    return false;
                };
                self.pos += len as usize;
                self.pos <= self.data.len()
            }
            6 => {
                // Array
                let Some(len) = self.read_u64() else {
                    return false;
                };
                for _ in 0..len {
                    if !self.skip_bincode_value() {
                        return false;
                    }
                }
                true
            }
            7 => {
                // Object
                let Some(len) = self.read_u64() else {
                    return false;
                };
                for _ in 0..len {
                    let Some(klen) = self.read_u64() else {
                        return false;
                    };
                    self.pos += klen as usize;
                    if self.pos > self.data.len() {
                        return false;
                    }
                    if !self.skip_bincode_value() {
                        return false;
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// 读取一个 BincodeValue 并直接转为规范化字符串（不分配中间 BincodeValue）
    pub(super) fn read_bincode_value_as_string(&mut self) -> Option<String> {
        let variant = self.read_u32()?;
        match variant {
            0 => Some("null".to_string()),
            1 => Some(
                if self.read_u8()? != 0 {
                    "true"
                } else {
                    "false"
                }
                .to_string(),
            ),
            2 => {
                if self.pos + 8 > self.data.len() {
                    return None;
                }
                let v = i64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
                self.pos += 8;
                Some(v.to_string())
            }
            3 => {
                if self.pos + 8 > self.data.len() {
                    return None;
                }
                let v = u64::from_le_bytes(self.data[self.pos..self.pos + 8].try_into().unwrap());
                self.pos += 8;
                Some(v.to_string())
            }
            4 => {
                let f = self.read_f64()?;
                Some(
                    format!("{:.15}", f)
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_string(),
                )
            }
            5 => self.read_string(),
            // H92 修复：Array(6)/Object(7) 无法用单一规范化字符串表示。
            // 之前统一返回 "null"，导致所有数组/对象字段被错误索引为 "null"。
            // 现在返回 None 表示该值不可索引（field_index 应跳过）。
            6 | 7 => {
                if !self.skip_bincode_value_rest(variant) {
                    return None;
                }
                None
            }
            _ => None,
        }
    }

    /// 跳过 variant 已读取后的剩余字节（variant tag 已消费）
    fn skip_bincode_value_rest(&mut self, variant: u32) -> bool {
        match variant {
            0 => true,
            1 => self.read_u8().is_some(),
            2..=4 => {
                self.pos += 8;
                self.pos <= self.data.len()
            }
            5 => {
                let Some(len) = self.read_u64() else {
                    return false;
                };
                self.pos += len as usize;
                self.pos <= self.data.len()
            }
            6 => {
                let Some(len) = self.read_u64() else {
                    return false;
                };
                for _ in 0..len {
                    if !self.skip_bincode_value() {
                        return false;
                    }
                }
                true
            }
            7 => {
                let Some(len) = self.read_u64() else {
                    return false;
                };
                for _ in 0..len {
                    let Some(klen) = self.read_u64() else {
                        return false;
                    };
                    self.pos += klen as usize;
                    if self.pos > self.data.len() {
                        return false;
                    }
                    if !self.skip_bincode_value() {
                        return false;
                    }
                }
                true
            }
            _ => false,
        }
    }
}
