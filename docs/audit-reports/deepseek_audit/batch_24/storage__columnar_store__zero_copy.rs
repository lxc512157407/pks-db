//! 零拷贝列访问接口
//!
//! 成熟度: [Production] — 基于 TypedColumn 的真零拷贝
//!
//! ColumnBlock.data 已迁移为 TypedColumn（连续同质内存），
//! 本模块直接返回底层 `&[T]` 切片，无任何拷贝。
//!
//! SIMD 友好：as_i64_slice / as_f64_slice 返回的切片可直接传入
//! autovectorized 循环或 SIMD intrinsics。

use super::block::ColumnBlock;
use super::types::TypedColumn;

/// 零拷贝列访问 trait
///
/// 为同质列提供类型化的直接内存访问，避免逐行枚举 match。
/// 所有方法返回底层 typed buffer 的引用，零拷贝。
pub trait ZeroCopyColumn {
    /// 当列底层为 I64 时，返回连续 `&[i64]`（零拷贝）
    fn as_i64_slice(&self) -> Option<&[i64]>;

    /// 当列底层为 F64 时，返回连续 `&[f64]`（零拷贝）
    fn as_f64_slice(&self) -> Option<&[f64]>;

    /// 当列底层为 Bool 时，返回连续 `&[bool]`（零拷贝）
    fn as_bool_slice(&self) -> Option<&[bool]>;

    /// 当列底层为 Str 时，返回 VarLenBuffer 引用（Arrow 式连续存储）
    fn as_str_buffer(&self) -> Option<&super::types::VarLenBuffer>;

    /// 当列底层为 U128（Uuid/IPv6）时，返回连续 `&[u128]`（零拷贝）
    fn as_u128_slice(&self) -> Option<&[u128]>;

    /// 当列底层为 Point 时，返回连续 `&[[f64; 2]]`（零拷贝）
    fn as_point_slice(&self) -> Option<&[[f64; 2]]>;

    /// 当列底层为 Rect 时，返回连续 `&[[f64; 4]]`（零拷贝）
    fn as_rect_slice(&self) -> Option<&[[f64; 4]]>;

    /// 提取所有非 Null 值的字符串引用
    ///
    /// 注意：此方法会遍历 null_bitmap，对每行返回 Option<&str>。
    fn extract_str_refs(&self) -> Vec<Option<&str>>;

    /// 检查列是否为同质 I64（底层 TypedColumn::I64）
    fn is_homogeneous_i64(&self) -> bool;

    /// 检查列是否为同质 F64（底层 TypedColumn::F64）
    fn is_homogeneous_f64(&self) -> bool;
}

impl ZeroCopyColumn for ColumnBlock {
    fn as_i64_slice(&self) -> Option<&[i64]> {
        self.data.as_i64_slice()
    }

    fn as_f64_slice(&self) -> Option<&[f64]> {
        self.data.as_f64_slice()
    }

    fn as_bool_slice(&self) -> Option<&[bool]> {
        match &self.data {
            TypedColumn::Bool(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    fn as_str_buffer(&self) -> Option<&super::types::VarLenBuffer> {
        match &self.data {
            TypedColumn::Str(v) => Some(v),
            _ => None,
        }
    }

    fn as_u128_slice(&self) -> Option<&[u128]> {
        self.data.as_u128_slice()
    }

    fn as_point_slice(&self) -> Option<&[[f64; 2]]> {
        self.data.as_point_slice()
    }

    fn as_rect_slice(&self) -> Option<&[[f64; 4]]> {
        self.data.as_rect_slice()
    }

    fn extract_str_refs(&self) -> Vec<Option<&str>> {
        if let Some(buf) = self.as_str_buffer() {
            (0..buf.len())
                .map(|i| {
                    if self.null_bitmap.get(i).copied().unwrap_or(false) {
                        None
                    } else {
                        Some(buf.get_str(i).unwrap_or(""))
                    }
                })
                .collect()
        } else {
            // 非 Str 列：无法提供 &str 引用
            vec![None; self.row_count]
        }
    }

    fn is_homogeneous_i64(&self) -> bool {
        matches!(self.data, TypedColumn::I64(_))
    }

    fn is_homogeneous_f64(&self) -> bool {
        matches!(self.data, TypedColumn::F64(_))
    }
}
