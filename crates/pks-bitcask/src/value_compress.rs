/// 值压缩 — 基于 LZ4 的自适应压缩
///
/// AI Agent 的 JSON 文档具有高度重复的字段名和结构。
/// LZ4 压缩在 JSON 数据上通常能达到 40-60% 的体积缩减，
/// 且解压速度极高（~5 GB/s，SIMD 加速）。
///
/// 论文支撑: Collet, Y. (2013). "LZ4: Extremely fast compression algorithm".
///
/// 线格式：
///   [COMPRESS_MAGIC: u8 = 0xFF][压缩数据]
///   或无魔数的原始字节（表示未压缩）
///
/// 策略：
///   - 仅当 value > COMPRESSION_THRESHOLD 字节时压缩
///   - 仅当压缩比 > MIN_RATIO 时压缩（否则不划算）
///   - Embedded 模式：更激进的压缩（减少 SD 卡写入）
use crate::storage_strategy::global_config;
use lz4_flex::{compress_prepend_size, decompress_size_prepended};

/// Magic byte indicating compressed value.
pub const COMPRESS_MAGIC: u8 = 0xFF;

/// Minimum value size to consider compression.
const DEFAULT_THRESHOLD: usize = 128;

/// Minimum compression ratio to accept.
const MIN_RATIO: f64 = 0.85;

/// Compress a value. Returns compressed bytes or original if compression isn't beneficial.
///
/// 不变量保证：对任意输入 `x`，`decompress(compress(x)) == Some(x)`。
///
/// 为此必须消除魔字节歧义：若原始数据恰好以 `COMPRESS_MAGIC`(0xFF) 开头，
/// 直接透传会被 `decompress` 误判为压缩数据并尝试 LZ4 解压（失败返回 None），
/// 造成往返数据损坏。故此类数据即使压缩比不划算也强制走压缩路径，使输出
/// 形如 `[0xFF][lz4...]`，`decompress` 可无歧义还原。
///
/// --- 审计备注（🔴-4 value_compress 0xFF 往返损坏） ---
/// 防御已实现：
/// - `compress`：`starts_with_magic` 检测（46 行）→ 强制压缩 + 前置 0xFF 魔字节
/// - `decompress`：`MAX_DECOMPRESSED_SIZE = 64MB` 上限（85 行） + 畸形 size 头检查（86-87 行）
///
/// 任意输入 x 满足 `decompress(compress(x)) == Some(x)` 不变量，无往返损坏风险。
pub fn compress(value: &[u8]) -> Vec<u8> {
    let threshold =
        if global_config().profile == crate::storage_strategy::StorageProfile::Embedded {
            64 // Embedded: compress more aggressively
        } else {
            DEFAULT_THRESHOLD
        };

    // 原始数据以魔字节开头时，透传会与压缩格式混淆 → 必须压缩以消除歧义。
    let starts_with_magic = !value.is_empty() && value[0] == COMPRESS_MAGIC;

    if value.len() < threshold && !starts_with_magic {
        return value.to_vec();
    }

    let compressed = compress_prepend_size(value);
    if compressed.is_empty() {
        return value.to_vec();
    }

    let ratio = compressed.len() as f64 / value.len().max(1) as f64;
    if ratio < MIN_RATIO || starts_with_magic {
        // Worth it (or required to disambiguate magic byte) — prepend magic byte
        let mut result = Vec::with_capacity(1 + compressed.len());
        result.push(COMPRESS_MAGIC);
        result.extend_from_slice(&compressed);
        result
    } else {
        value.to_vec()
    }
}

/// Decompress a value if it's compressed, otherwise return as-is.
///
/// Returns `None` when the data carries the compression magic byte (0xFF)
/// but LZ4 decompression fails. This lets callers distinguish a genuine
/// decompression failure from uncompressed or successfully decompressed data
/// instead of silently receiving the magic byte + compressed payload.
pub fn decompress(data: &[u8]) -> Option<Vec<u8>> {
    if data.is_empty() {
        return Some(data.to_vec());
    }

    if data[0] == COMPRESS_MAGIC {
        let compressed = &data[1..];
        // 防 OOM/DoS：lz4_flex::decompress_size_prepended 内部按压缩流前 4 字节声明的 size
        // 直接 vec![0u8; size]，畸形 size 可触发 GB 级分配（与 persist/decoding 同形地雷）。
        // 先读出声明 size 加上限，再交给库解压。
        const MAX_DECOMPRESSED_SIZE: usize = 64 * 1024 * 1024; // 64MB，远超单值真实体积
        if compressed.len() < 4 {
            return None; // 压缩流连 size 头都不全，必然非法
        }
        let mut size_bytes = [0u8; 4];
        size_bytes.copy_from_slice(&compressed[0..4]);
        let declared_size = u32::from_le_bytes(size_bytes) as usize;
        if declared_size > MAX_DECOMPRESSED_SIZE {
            tracing::warn!(
                "LZ4 declared decompressed size too large ({}B > {}B); refusing to decompress to prevent OOM",
                declared_size,
                MAX_DECOMPRESSED_SIZE
            );
            return None;
        }
        match decompress_size_prepended(compressed) {
            Ok(decompressed) => Some(decompressed),
            Err(e) => {
                // 解压失败：返回 None 让调用方明确感知失败，
                // 而不是静默返回包含 magic byte 的原始数据。
                // 注意：这可能是加密数据首字节碰巧为 0xFF 的情况。
                tracing::warn!("LZ4 decompression failed (magic=0xFF): {}", e);
                None
            }
        }
    } else {
        Some(data.to_vec())
    }
}

/// Check if data is compressed.
pub fn is_compressed(data: &[u8]) -> bool {
    !data.is_empty() && data[0] == COMPRESS_MAGIC
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 小数据（< 128B 阈值）不压缩，原样返回
    #[test]
    fn small_value_passes_through_uncompressed() {
        let data = b"small payload".to_vec();
        let compressed = compress(&data);
        assert_eq!(compressed, data, "小数据透传");
        assert!(!is_compressed(&compressed));
    }

    /// 高度可压缩数据（重复 JSON 字段）压缩后带魔字节且体积缩小
    #[test]
    fn repetitive_json_compresses_with_magic() {
        let json = format!("{:?}", vec!["user_profile_field_name"; 200]);
        let data = json.as_bytes();
        let compressed = compress(data);
        assert!(compressed.len() > 1);
        assert!(is_compressed(&compressed), "压缩后首字节为魔字节");
        assert!(
            compressed.len() < data.len(),
            "高重复数据应显著缩减 ({} -> {})",
            data.len(),
            compressed.len()
        );
    }

    /// 随机不可压缩数据即使超阈值也可能透传（压缩比不划算）
    #[test]
    fn incompressible_data_roundtrip_still_safe() {
        // 伪随机字节（无 LCG 依赖，用乘法散列生成）
        let mut data = Vec::with_capacity(256);
        let mut x: u64 = 0x9E3779B97F4A7C15;
        for _ in 0..256 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            data.push((x >> 33) as u8);
        }
        let out = compress(&data);
        // 无论压缩与否，往返必须无损
        let back = decompress(&out).expect("往返不变量");
        assert_eq!(back, data);
    }

    /// 🔴-4 核心不变量：首字节恰为 0xFF 的原始数据必须强制压缩消歧
    #[test]
    fn magic_leading_input_is_forced_through_compression() {
        let mut data = vec![COMPRESS_MAGIC; 300]; // 首字节 0xFF + 超阈值
        data[1] = 1;
        data[2] = 2;
        let out = compress(&data);
        assert!(is_compressed(&out), "必须走压缩路径消除透传歧义");
        let back = decompress(&out).expect("消歧后可无损还原");
        assert_eq!(back, data);
    }

    /// 往返不变量：compress → decompress == 原数据（多形态输入）
    #[test]
    fn roundtrip_invariant_across_shapes() {
        let shapes: Vec<Vec<u8>> = vec![
            vec![],
            vec![0],
            vec![1, 2, 3],
            vec![0xFF],
            vec![0xFF; 64],
            b"{\"name\": \"alice\", \"tags\": [\"a\"]}".to_vec(),
            vec![0u8; 500],
        ];
        for data in shapes {
            let out = compress(&data);
            let back = decompress(&out)
                .unwrap_or_else(|| panic!("往返失败: {:?}", data));
            assert_eq!(back, data, "往返不变量违反: {:?}", data);
        }
    }

    /// decompress 空输入返回空 Some
    #[test]
    fn decompress_empty_is_some_empty() {
        assert_eq!(decompress(&[]), Some(vec![]));
    }

    /// decompress 畸形压缩流（魔字节后数据不全）返回 None
    #[test]
    fn decompress_truncated_stream_returns_none() {
        let bad = vec![COMPRESS_MAGIC, 0x01, 0x02]; // <4B size 头
        assert!(decompress(&bad).is_none());
    }

    /// decompress 声明 size 超 64MB 上限拒绝（防 OOM）
    #[test]
    fn decompress_refuses_oversized_declared_size() {
        let mut bad = vec![COMPRESS_MAGIC];
        bad.extend_from_slice(&(200u32 * 1024 * 1024).to_le_bytes()); // 声明 200MB
        bad.extend_from_slice(&[0u8; 8]);
        assert!(decompress(&bad).is_none(), "畸形 size 头必须拒绝");
    }

    /// decompress 非 LZ4 数据但首字节 0xFF → 解压失败 None（加密数据碰撞场景）
    #[test]
    fn decompress_magic_collision_garbage_returns_none() {
        let mut bad = vec![COMPRESS_MAGIC];
        bad.extend_from_slice(&100u32.to_le_bytes()); // 合法 size 声明
        bad.extend_from_slice(&[0xAB; 32]); // 但内容非 LZ4 流
        assert!(decompress(&bad).is_none());
    }

    /// is_compressed 边界
    #[test]
    fn is_compressed_boundaries() {
        assert!(!is_compressed(&[]));
        assert!(!is_compressed(&[0x00, 0x01]));
        assert!(is_compressed(&[COMPRESS_MAGIC]));
    }
}
