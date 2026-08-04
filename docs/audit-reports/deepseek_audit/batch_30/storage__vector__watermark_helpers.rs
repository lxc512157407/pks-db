//! 向量水印辅助类型与函数（从 watermark.rs 拆分）
//!
//! 实现成熟度: [Partial]
//!
//! 统计结构和哈希函数独立存放。

use super::hnsw::NodeId;

/// 水印统计
#[derive(Debug, Clone)]
pub struct WatermarkStats {
    pub embedded_nodes: usize,
    pub watermark_size: usize,
    pub capacity: usize,
    pub transparent_count: usize,
}

/// 简易哈希函数（用于确定透明节点和水印位置）
pub(super) fn simple_hash(key: u64, node_id: NodeId) -> u64 {
    let mut h = key;
    h = h.wrapping_mul(0x517cc1b727220a95);
    h ^= node_id as u64;
    h = h.wrapping_mul(0x517cc1b727220a95);
    h ^= h >> 32;
    h
}
