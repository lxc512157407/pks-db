//! Region 分区管理器 (PKS-DB v0.5)。
//!
//! 设计原则：
//! - Region = 命名空间日志的逻辑分区
//! - Active Region: 可变，接受写入
//! - Sealed Region: 不可变，已优化（Zone Map + Field Index + Dead Map）
//! - Stripe = Region 内的子单元，Zone Map 粒度
//! - 封印时优化：索引构建在封印时进行，不在写入期间
//!
//! 性能特征：
//! - 写入路径：O(1) 追加，与 emdb 相同（零开销）
//! - 封印：O(Region_size) 一次性扫描
//! - 查询：Zone Map 裁剪（跳过 60-90% 条带）+ Field Index（位图交集）
//! - GC：Stripe 级粒度，仅重写高死亡率的条带

mod manager;
mod types;
mod zone_map;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod types_zone_more_tests;

pub use manager::RegionManager;
pub use types::{
    DEFAULT_REGION_CAPACITY, DEFAULT_STRIPE_SIZE, GC_DEAD_RATIO_THRESHOLD, RegionMeta, RegionState,
    StripeStats,
};
pub use zone_map::ZoneMapCondition;

// Plan34 S3-c 批2B 随迁：RegionMeta（本地）→ SealedRegionMeta（pks_common）
// 孤儿规则要求 impl 随本地类型所在 crate。
// ========================================================================

impl From<crate::region::RegionMeta> for pks_common::storage_backend::SealedRegionMeta {
    fn from(meta: crate::region::RegionMeta) -> Self {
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

