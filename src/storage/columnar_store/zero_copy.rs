//! 零拷贝列访问接口
//!
//! 成熟度: [Partial] — trait 定义 + 批量提取实现完成，SoA 零拷贝存储待 PAX 集成
//!
//! 当前问题：ColumnBlock 存储为 Vec<ColumnValue>（AoS，Array of Structs），
//! 每次扫描都要 match 枚举分支，无法向量化。
//!
//! 目标：为同质列（如全部 Int64）提供连续内存访问接口，
//! 让 SIMD/向量化扫描直接操作 &[i64] / &[f64]。
//!
//! 两阶段实现：
//! 1. 当前：批量提取到连续 Vec（一次拷贝，但比逐行 match 快 5-10x）
//! 2. PAX 集成后：TypedColumnBlock<T> 直接存储 Vec<T>，as_slice 真正零拷贝

use super::block::ColumnBlock;
use super::types::ColumnValue;

/// 零拷贝列访问 trait
///
/// 为同质列提供类型化的批量数据访问，避免逐行枚举 match。
pub trait ZeroCopyColumn {
    /// 当列全部为 Int64 时，提取为连续 &[i64]
    ///
    /// 返回 None 表示列非同质（含非 Int64 值或 Null）。
    /// 注意：当前实现会拷贝到新 Vec；PAX SoA 集成后可直接返回底层切片。
    fn extract_i64_slice(&self) -> Option<Vec<i64>>;

    /// 当列全部为 Float64 时，提取为连续 &[f64]
    fn extract_f64_slice(&self) -> Option<Vec<f64>>;

    /// 当列全部为 Bool 时，提取为连续 Vec<bool>
    fn extract_bool_slice(&self) -> Option<Vec<bool>>;

    /// 提取所有非 Null 值的字符串引用（零拷贝，返回 &str 引用）
    fn extract_str_refs(&self) -> Vec<Option<&str>>;

    /// 检查列是否为同质 Int64（无 Null、无其他类型）
    fn is_homogeneous_i64(&self) -> bool;

    /// 检查列是否为同质 Float64
    fn is_homogeneous_f64(&self) -> bool;
}

impl ZeroCopyColumn for ColumnBlock {
    fn extract_i64_slice(&self) -> Option<Vec<i64>> {
        // 预检查：全部为 Int64 才提取
        if !self.is_homogeneous_i64() {
            return None;
        }
        let mut result = Vec::with_capacity(self.row_count);
        for val in &self.data {
            if let ColumnValue::Int64(v) = val {
                result.push(*v);
            }
        }
        Some(result)
    }

    fn extract_f64_slice(&self) -> Option<Vec<f64>> {
        if !self.is_homogeneous_f64() {
            return None;
        }
        let mut result = Vec::with_capacity(self.row_count);
        for val in &self.data {
            if let ColumnValue::Float64(v) = val {
                result.push(*v);
            }
        }
        Some(result)
    }

    fn extract_bool_slice(&self) -> Option<Vec<bool>> {
        // 预检查：全部为 Bool
        if self.data.iter().any(|v| !matches!(v, ColumnValue::Bool(_))) {
            return None;
        }
        let mut result = Vec::with_capacity(self.row_count);
        for val in &self.data {
            if let ColumnValue::Bool(v) = val {
                result.push(*v);
            }
        }
        Some(result)
    }

    fn extract_str_refs(&self) -> Vec<Option<&str>> {
        self.data
            .iter()
            .map(|v| match v {
                ColumnValue::String(s) => Some(s.as_str()),
                ColumnValue::Null => None,
                _ => None,
            })
            .collect()
    }

    fn is_homogeneous_i64(&self) -> bool {
        self.data.iter().all(|v| matches!(v, ColumnValue::Int64(_)))
    }

    fn is_homogeneous_f64(&self) -> bool {
        self.data
            .iter()
            .all(|v| matches!(v, ColumnValue::Float64(_)))
    }
}
