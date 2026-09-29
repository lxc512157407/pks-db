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
        // bytes.len() ≤ 32 已校验，右对齐拷贝恒在界内
        if let Some(dst) = padded.get_mut(32 - bytes.len()..) {
            dst.copy_from_slice(bytes);
        }
        // 定长 32 字节数组的 8 字节对齐切片恒存在；用 get + ok_or_else 兜底
        let word = |range: std::ops::Range<usize>| -> PksResult<u64> {
            padded
                .get(range)
                .and_then(|s| s.try_into().ok())
                .map(u64::from_be_bytes)
                .ok_or_else(|| PksError::ValidationError(pks_common::i18n::msg("U256: fixed-size slice construction failed", &[])))
        };
        Ok(Self {
            words: [
                word(24..32)?,
                word(16..24)?,
                word(8..16)?,
                word(0..8)?,
            ],
        })
    }

    /// 转为 32 字节大端序
    pub fn to_bytes_be(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for i in 0..4 {
            // 3-i 与 i*8 恒在界内（i ≤ 3）；get 兜底 0 消除裸索引
            let be = self.words.get(3 - i).copied().unwrap_or(0).to_be_bytes();
            if let Some(dst) = out.get_mut(i * 8..(i + 1) * 8) {
                dst.copy_from_slice(&be);
            }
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
        // input.len() ≥ 8 已校验，索引 0..7 恒在界内；用 get 显式消除裸索引
        Ok(Self {
            words: [
                (input.get(1).copied().unwrap_or(0) as u64) << 32
                    | (input.get(0).copied().unwrap_or(0) as u64),
                (input.get(3).copied().unwrap_or(0) as u64) << 32
                    | (input.get(2).copied().unwrap_or(0) as u64),
                (input.get(5).copied().unwrap_or(0) as u64) << 32
                    | (input.get(4).copied().unwrap_or(0) as u64),
                (input.get(7).copied().unwrap_or(0) as u64) << 32
                    | (input.get(6).copied().unwrap_or(0) as u64),
            ],
        })
    }

    /// 转为 8 × u32 小端序（GPU shader 兼容格式）
    ///
    /// # Panics
    ///
    /// 调用方保证 output.len() >= 8（已通过 PksResult 返回错误），索引恒在界内。
    #[allow(clippy::indexing_slicing)] // output.len() >= 8 校验后索引 0..7 恒安全
    pub fn to_u32_slice(&self, output: &mut [u32]) -> PksResult<()> {
        if output.len() < 8 {
            return Err(PksError::ValidationError(format!(
                "U256::to_u32_slice: need at least 8 u32, got {}",
                output.len()
            )));
        }
        // output.len() ≥ 8 已校验，索引 0..7 恒在界内；用索引直接赋值
        for i in 0..4 {
            let w = self.words.get(i).copied().unwrap_or(0);
            output[i * 2] = w as u32;
            output[i * 2 + 1] = (w >> 32) as u32;
        }
        Ok(())
    }
}
