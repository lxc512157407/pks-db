//! 列块 (Column Block) — 固定行数的列数据存储单元
//!
//! 双阶段写入模型：
//! 1. push 阶段：值缓冲到 `pending: Vec<ColumnValue>`
//! 2. finalize 阶段：`TypedColumn::from_values(pending)` 归一化为连续 typed buffer
//!
//! finalize 后的块支持 SIMD 直接 load（as_i64_slice / as_f64_slice 等），
//! zone_map / encoding 计算在 typed buffer 上高效完成。

use std::collections::HashSet;

use super::types::{ColumnValue, Encoding, TypedColumn, compare_values, values_equal};
use super::zone_map::ZoneMap;

mod encoding_select;
#[cfg(test)]
mod encoding_select_tests;
pub use encoding_select::value_distinct_key;
use encoding_select::*;

/// 默认块行数
pub const BLOCK_SIZE: usize = 1024;

/// 列块 — 固定行数的列数据存储单元
///
/// 双阶段生命周期：
/// - **Building**（push 中）：`pending` 非空，`data` 为 I64 空列占位
/// - **Finalized**（finalize 后）：`data` 为归一化的 TypedColumn，`pending` 已清空
#[derive(Clone)]
pub struct ColumnBlock {
    /// 归一化后的 typed buffer（finalize 后可用）
    pub data: TypedColumn,
    /// 写入缓冲（finalize 前使用，finalize 后清空）
    pub pending: Vec<ColumnValue>,
    /// Null 位图（push 时维护，finalize 后保留）
    pub null_bitmap: Vec<bool>,
    /// Zone Map
    pub zone_map: Option<ZoneMap>,
    /// JSON 键 GIN 倒排（C-2 存储层）：键→PK 集。仅内存、随块重建，不序列化进 .pax。
    pub gin: Option<GinPosting>,
    /// 编码类型
    pub encoding: Encoding,
    /// 行数
    pub row_count: usize,
}

impl Default for ColumnBlock {
    fn default() -> Self {
        Self::new()
    }
}

// ========================================================================
// 第十四批洼地清偿：ColumnBlock 生命周期 + fused zone-map 三车道。
// ========================================================================
// ===== 模块拆分（2026-09-26，自原 1051 行 mod.rs 拆出 impl 分族）=====
mod block_lifecycle;
mod block_zonemap;
mod block_encode;
mod block_query;
mod block_gin;

pub(crate) use block_encode::*;
pub(crate) use block_lifecycle::*;
pub(crate) use block_query::*;
pub(crate) use block_zonemap::*;
pub use block_gin::GinPosting;

#[cfg(test)]
mod r25_column_block_lifecycle_tests;


// ========================================================================
// 聚合辅助函数（SIMD 加速，具体类型，零物化）
// ========================================================================

/// 把 null_bitmap（Vec<bool>，1B/元素）即时打包为 u64 bitmask
///
/// bit i = 1 表示第 i 行为 null。长度按 64 位向上取整补零。
/// 返回的 bitmask 长度 = ceil(len / 64)。

#[cfg(test)]
mod tests;
#[cfg(test)]
mod block_more_tests;
