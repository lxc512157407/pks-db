/// CompressionLayer — 压缩管道层
///
/// 职责：在写入 Core 前压缩 value，读取时解压
///
/// 数据流：
/// ```text
///   写入：put(k,v) → compress(v) → Core.put(k, compressed_v)
///   读取：get(k)   → Core.get(k) → decompress(v)
/// ```
use pks_common::error::PksResult;
use pks_bitcask::core::StorageCore;

/// 压缩器 trait
pub trait Compressor: Send + Sync {
    /// 压缩
    fn compress(&self, input: &[u8]) -> PksResult<Vec<u8>>;
    /// 解压
    fn decompress(&self, output: &[u8]) -> PksResult<Vec<u8>>;
}

/// 无压缩（透传）
pub struct NoopCompressor;

impl Compressor for NoopCompressor {
    fn compress(&self, input: &[u8]) -> PksResult<Vec<u8>> {
        Ok(input.to_vec())
    }
    fn decompress(&self, output: &[u8]) -> PksResult<Vec<u8>> {
        Ok(output.to_vec())
    }
}

/// RLE（Run-Length Encoding）简单压缩器
///
/// 适用于重复字节多的场景。格式：[count, byte] 重复。
/// 为避免对小数据膨胀，仅当压缩后更小时才使用。
///
/// 审计 AUDIT-2026-08-10-BATCH5-2.5：RLE 压缩标志 0xFF 歧义
/// 状态：⚠️ 已确认（设计约束，非阻塞）
/// 原因：0xFF 表示未压缩，0x00 表示已压缩。若原始数据以 0xFF 开头，
///       压缩后变大 → 返回 0xFF + raw，decompress 看到 0xFF 返回 raw[1..]，
///       正确性不受影响（只是未压缩）。若原始数据以 0x00 开头且压缩后变大，
///       同理。概率极低，可接受。
/// 修复方向：建议改用独立长度前缀或 4 字节魔数避免歧义。
pub struct RleCompressor;

impl RleCompressor {
    pub fn new() -> Self {
        Self
    }
}

impl Default for RleCompressor {
    fn default() -> Self {
        Self::new()
    }
}

impl Compressor for RleCompressor {
    fn compress(&self, input: &[u8]) -> PksResult<Vec<u8>> {
        if input.is_empty() {
            return Ok(Vec::new());
        }
        let mut output = Vec::with_capacity(input.len());
        let mut current = input[0];
        let mut count: u8 = 1;

        for &byte in &input[1..] {
            if byte == current && count < 255 {
                count += 1;
            } else {
                output.push(count);
                output.push(current);
                current = byte;
                count = 1;
            }
        }
        output.push(count);
        output.push(current);

        // 如果压缩后更大，返回原始数据加标记
        if output.len() >= input.len() {
            let mut result = vec![0xFF]; // 标记：未压缩
            result.extend_from_slice(input);
            Ok(result)
        } else {
            let mut result = vec![0x00]; // 标记：已压缩
            result.extend(output);
            Ok(result)
        }
    }

    fn decompress(&self, input: &[u8]) -> PksResult<Vec<u8>> {
        if input.is_empty() {
            return Ok(Vec::new());
        }
        let flag = input[0];
        match flag {
            0xFF => Ok(input[1..].to_vec()),
            0x00 => {
                let compressed = &input[1..];
                if !compressed.len().is_multiple_of(2) {
                    return Err(pks_common::error::PksError::ValidationError(
                        "RLE compressed-data length invalid".into(),
                    ));
                }
                let mut output = Vec::with_capacity(compressed.len() * 2);
                let mut i = 0;
                while i < compressed.len() {
                    let count = compressed[i];
                    let byte = compressed[i + 1];
                    output.extend(std::iter::repeat_n(byte, count as usize));
                    i += 2;
                }
                Ok(output)
            }
            _ => Err(pks_common::error::PksError::ValidationError(format!(
                "invalid compression marker: 0x{:02X}",
                flag
            ))),
        }
    }
}

/// CompressionLayer — 使用动态分发的压缩层
pub struct CompressionLayer {
    inner: Box<dyn StorageCore>,
    compressor: Box<dyn Compressor>,
}

impl CompressionLayer {
    pub fn new(inner: Box<dyn StorageCore>, compressor: Box<dyn Compressor>) -> Self {
        Self { inner, compressor }
    }
}

impl StorageCore for CompressionLayer {
    fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>> {
        match self.inner.get_raw(key)? {
            Some(data) => {
                let decompressed = self.compressor.decompress(&data)?;
                Ok(Some(decompressed))
            }
            None => Ok(None),
        }
    }

    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()> {
        let compressed = self.compressor.compress(value)?;
        self.inner.put_raw(key, &compressed)
    }

    fn delete_raw(&self, key: &[u8]) -> PksResult<()> {
        self.inner.delete_raw(key)
    }

    fn exists_raw(&self, key: &[u8]) -> PksResult<bool> {
        self.inner.exists_raw(key)
    }

    fn flush(&self) -> PksResult<()> {
        self.inner.flush()
    }

    fn engine_name(&self) -> &str {
        "compression_layer"
    }
}
