//! PKS-DB 存储后端模块
//!
//! 自研 Bitcask 引擎已完全替代 emdb
//!
//! 设计原则：二进制优先
//! - 所有 JSON 操作默认调用二进制版本（通过自动转换）
//! - 后端只需实现二进制接口，JSON 接口自动工作
//! - 后端可选择性覆盖 JSON 接口以优化特定场景
//!
//! 模块结构：
//! - types：SmallStr/CompactValue/Row（Plan34 已下沉 pks_common::value，此处 re-export）
//! - decimal：定点数工具（Plan34 已下沉 pks_common::decimal，此处 re-export）
//! - serialize：序列化/反序列化函数
//! - transaction：事务类型定义
//! - utils：工具函数

pub mod decimal;
/// serialize/timestamp/transaction/utils 已下沉 pks_common::backend_utils
/// （Plan34 S3-c 批2A），原位 re-export 保持全库
/// `crate::storage::pks_backend::X` 路径零改动。
pub use pks_common::backend_utils::serialize;
pub use pks_common::backend_utils::timestamp;
pub use pks_common::backend_utils::transaction;
pub mod types;
pub use pks_common::backend_utils::utils;

// Re-export types
pub use types::{CompactValue, Row, SmallStr};
pub use pks_common::backend_utils::TimestampOracle;
pub use pks_common::backend_utils::{Transaction, TransactionStatus};

// Re-export utilities for external use
pub use pks_common::backend_utils::utils::{apply_update_operation_to_value, eval_filter_op, filter_rows, project_fields};

/// （Plan34 S3-b：SealedRegionMeta/RangeBound/NumericOrStr/RangeHint 已下沉
/// pks_common::storage_backend，原位 re-export 保持
/// `crate::storage::pks_backend::X` 零改动。）
pub use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint, SealedRegionMeta};
/// （Plan34 S3-b：ChunkColumn/ColumnarChunk 已下沉
/// pks_common::storage_backend，原位 re-export 保持
/// `crate::storage::pks_backend::X` 零改动。）
pub use pks_common::storage_backend::{ChunkColumn, ColumnarChunk};

// ========================================================================
// 类型兼容：region::RegionMeta → SealedRegionMeta（下一代架构 Breaking Change）
// ========================================================================

impl From<crate::storage::region::RegionMeta> for SealedRegionMeta {
    fn from(meta: crate::storage::region::RegionMeta) -> Self {
        let mut field_ranges: std::collections::HashMap<String, (Option<f64>, Option<f64>)> =
            std::collections::HashMap::new();
        for stripe in &meta.stripe_stats {
            for (field, min_val) in &stripe.field_min {
                let max_val = stripe.field_max.get(field);
                let min_f64 = match min_val {
                    serde_json::Value::Number(n) => n.as_f64(),
                    _ => None,
                };
                let max_f64 = max_val.and_then(|v| match v {
                    serde_json::Value::Number(n) => n.as_f64(),
                    _ => None,
                });
                field_ranges
                    .entry(field.clone())
                    .and_modify(|(cur_min, cur_max)| {
                        if let Some(new_min) = min_f64
                            && cur_min.is_none_or(|cur| new_min < cur)
                        {
                            *cur_min = Some(new_min);
                        }
                        if let Some(new_max) = max_f64
                            && cur_max.is_none_or(|cur| new_max > cur)
                        {
                            *cur_max = Some(new_max);
                        }
                    })
                    .or_insert((min_f64, max_f64));
            }
        }
        Self {
            region_id: meta.region_id,
            field_ranges,
        }
    }
}

/// StorageBackend trait — 统一存储后端接口
///
/// （Plan34 S3-b：trait 本体已下沉 pks-common::storage_backend，原位
/// re-export 保持 `crate::storage::pks_backend::StorageBackend` 与
/// `crate::storage::StorageBackend` 零改动——35 消费文件。）
pub use pks_common::storage_backend::StorageBackend;
