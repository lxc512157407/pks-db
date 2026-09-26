//! PaxTable 写入缓冲和旋转方法
//!
//! 将 buffer/buffer_compact 旋转成列式 PaxBlock 的逻辑。
//! 批量路径采用 fork-join：chunk 数超阈值时 rayon 并行构建 block 数据（CPU 密集），
//! 再串行注册到表（&mut self，避免数据竞争）。
//!
//! 审计 AUDIT-2026-08-10-BATCH5-2.3：unsafe 块 SAFETY 注释
//! 状态：⚠️ 已确认（非阻塞）
//! 原因：多处 `slice.get_unchecked(col_idx)` 假设 col_idx < slice.len()，
//!       调用方已通过 `if col_idx < slice.len()` 守卫，但未用 `// SAFETY:`
//!       注释显式说明不变式，不利于后续审计。
//! 修复方向：为每个 unsafe 块添加 SAFETY 注释，或改用 get() 让编译器推导。

use pks_common::entity::FieldType;
use pks_bitcask::bloom::FieldBloomFilters;
use crate::columnar_store::BLOCK_SIZE;
use crate::columnar_store::types::{ColumnValue, TypedColumn, VarLenBuffer};
use crate::columnar_store::zone_map::ZoneMap;
use crate::pax_parallel::adaptive_threshold;
use crate::pax_backend::sharded_key_index::ShardedKeyIndex;
use pks_common::value::CompactValue;
use rayon::prelude::*;
use serde_json::Value;

// ========================================================================
// 自适应 block 大小：数据量越大 block 越大，减少 register 次数
// ========================================================================

/// 根据数据量自适应 block 大小
#[inline]
pub(super) fn adaptive_block_size(row_count: usize) -> usize {
    match row_count {
        0..=9_999 => 1024,
        10_000..=99_999 => 4096,
        100_000..=999_999 => 8192,
        _ => 16384, // 上限：避免单块过大影响 tiered eviction + zone_map 粒度
    }
}

// ========================================================================
// Schema 驱动：列类型分类（零推断一遍扫描）
// ========================================================================

/// 列类型分类——将 FieldType / CompactValue 统一归为 4 种物理存储类型。
///
/// 有 schema 时从 FieldType 直接确定（零扫描）；
/// 无 schema 时从第一个非 Null 值确定（first-row-wins，极快）。
#[derive(Clone, Copy, PartialEq, Debug)]
/// 列物理类型（plan33 起对 rotation_cluster 可见：提键器按此镜像布局）
pub(crate) enum ColKind {
    I64,
    F64,
    Bool,
    Str,
}

/// Date/Timestamp 列的字符串边界转换目标（build_gen_col_temporal 用）。
#[derive(Clone, Copy)]
pub(crate) enum TemporalKind {
    Date,
    /// Time 列（当天微秒整型存储；字符串字面量按 time_str_to_us 边界转换）
    Time,
    Timestamp,
}

/// 列累加器：在 build_block_from_raw 的单遍扫描中按列收集 typed buffer + min/max
enum ColAcc {
    I64(Vec<i64>, i64, i64),
    F64(Vec<f64>, f64, f64),
    Bool(Vec<bool>),
    Str(VarLenBuffer),
}

impl ColKind {
    /// 从 schema 的 FieldType 推断（零扫描，直接 match）
    #[inline]
    pub(crate) fn from_field_type(ft: &FieldType) -> Self {
        match ft {
            FieldType::F64 => ColKind::F64,
            FieldType::Bool => ColKind::Bool,
            FieldType::String
            | FieldType::Bytes
            | FieldType::Json
            | FieldType::Enum { .. }
            | FieldType::Array { .. }
            | FieldType::Struct { .. } => ColKind::Str,
            // Decimal → Str 列：decimal 全链路以字符串形态流转（JSON 写入 "1234.56" /
            // DSQP 读回字符串 / arrow_conv VarStr→parse_decimal_to_i128→Decimal128Array）。
            // 若归 I64 列，"250.00".parse::<i64>() 失败 → unwrap_or(0) 静默清零（2026-08-21 TPC-H 实锤）。
            FieldType::Decimal { .. } => ColKind::Str,
            // I64/Serial/Date/Timestamp/Uuid → 整数存储
            _ => ColKind::I64,
        }
    }

    /// 从 CompactValue 推断（无 schema 时的 first-row-wins）
    #[inline]
    fn from_compact_value(v: &CompactValue) -> Self {
        match v {
            CompactValue::F64(_) => ColKind::F64,
            CompactValue::Bool(_) => ColKind::Bool,
            CompactValue::SmallStr(_) | CompactValue::String(_) | CompactValue::Json(_) => {
                ColKind::Str
            }
            // I64/U64/Null → 整数存储
            _ => ColKind::I64,
        }
    }
}

// ===== 模块拆分（2026-09-26，自原 3738 行单文件按层拆出；测试模块原名单独成文件）=====
// 值列构建器：Vec<Value> → typed buffer（schema 驱动）
mod value_columns;
mod value_columns_str;
// PaxBlock 构建：CompactValue 直建主入口
mod block_build;
// build_gen_col_* 按类型分族
mod gen_cols_f64;
mod gen_cols_i64;
mod gen_cols_str_misc;
mod gen_cols_temporal;
// raw 字节路径 + 累加器/finalize
mod raw_build;
// 解码族：快路径 / 慢路径 / 字符串慢路径
mod fast_decode;
mod decode_slow;
mod decode_str;
// 写缓冲与重聚簇
mod write_buffer;

// 层级修正：拆分后子模块的 super 少一层，re-export 父模块符号
pub(super) use super::PaxTable;
pub(super) use super::pax_blocks;
pub(super) use super::TypedColumnSlice;
pub(super) use value_columns::*;
pub(super) use value_columns_str::*;


#[cfg(test)]
mod pax_write_buffer_tests;
#[cfg(test)]
mod pax_write_block_build_tests;
#[cfg(test)]
mod pax_write_d9_typed_column_tests;
#[cfg(test)]
mod pax_recluster_with_key_tests;
#[cfg(test)]
mod pax_write_deep_value_column_tests;
#[cfg(test)]
mod slow_decode_lib_tests;
