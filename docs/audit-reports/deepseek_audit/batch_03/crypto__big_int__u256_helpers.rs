//! U256 类型转换辅助方法
//!
//! 从 u256.rs 拆分，集中管理字节序 / GPU shader 格式互转。

use crate::error::{PksError, PksResult};

use super::u256::U256;

impl U256 {
    /// 从字节切片构造（大端序，用于国密标准参数）
    pub fn from_bytes_be(bytes: &[u8]) -> PksResult<Self> {
        if bytes.len() > 32 {
            return Err(PksError::ValidationError(format!(
                "U256: input too long, expected <= 32 bytes, got {}",
                bytes.len()
            )));
        }
        let mut padded = [0u8; 32];
        padded[32 - bytes.len()..].copy_from_slice(bytes);
        Ok(Self {
            words: [
                u64::from_be_bytes([
                    padded[24], padded[25], padded[26], padded[27], padded[28], padded[29],
                    padded[30], padded[31],
                ]),
                u64::from_be_bytes([
                    padded[16], padded[17], padded[18], padded[19], padded[20], padded[21],
                    padded[22], padded[23],
                ]),
                u64::from_be_bytes([
                    padded[8], padded[9], padded[10], padded[11], padded[12], padded[13],
                    padded[14], padded[15],
                ]),
                u64::from_be_bytes([
                    padded[0], padded[1], padded[2], padded[3], padded[4], padded[5], padded[6],
                    padded[7],
                ]),
            ],
        })
    }

    /// 转为 32 字节大端序
    pub fn to_bytes_be(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for i in 0..4 {
            let be = self.words[3 - i].to_be_bytes();
            out[i * 8..(i + 1) * 8].copy_from_slice(&be);
        }
        out
    }

    /// 转为十六进制字符串
    pub fn to_hex(&self) -> String {
        let bytes = self.to_bytes_be();
        bytes.iter().map(|b| format!("{:02x}", b)).collect()
    }

    /// 从 8 × u32 小端序切片构造（GPU shader 兼容格式）
    pub fn from_u32_slice(input: &[u32]) -> PksResult<Self> {
        if input.len() < 8 {
            return Err(PksError::ValidationError(format!(
                "U256::from_u32_slice: need at least 8 u32, got {}",
                input.len()
            )));
        }
        Ok(Self {
            words: [
                (input[1] as u64) << 32 | (input[0] as u64),
                (input[3] as u64) << 32 | (input[2] as u64),
                (input[5] as u64) << 32 | (input[4] as u64),
                (input[7] as u64) << 32 | (input[6] as u64),
            ],
        })
    }

    /// 转为 8 × u32 小端序（GPU shader 兼容格式）
    pub fn to_u32_slice(&self, output: &mut [u32]) -> PksResult<()> {
        if output.len() < 8 {
            return Err(PksError::ValidationError(format!(
                "U256::to_u32_slice: need at least 8 u32, got {}",
                output.len()
            )));
        }
        for i in 0..4 {
            output[i * 2] = self.words[i] as u32;
            output[i * 2 + 1] = (self.words[i] >> 32) as u32;
        }
        Ok(())
    }
}
