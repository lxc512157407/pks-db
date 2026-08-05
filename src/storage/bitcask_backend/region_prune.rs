//! 🟠-23：Region 级裁剪扫描实现
//!
//! 实现 StorageBackend::sealed_region_metas 和 scan_filtered_in_regions。
//! 从 PksEngine 的 RegionManager 提取已封印 Region 的 FieldZoneMap，
//! 转换为后端无关的 SealedRegionMeta，供 filter_optimizer 做区域级裁剪。

use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::pks_backend::{Row, SealedRegionMeta};
use crate::storage::pks_backend::utils::filter::filter_rows;

use std::collections::{HashMap, HashSet};

#[allow(dead_code)]
impl BitcaskBackend {
    /// 🟠-22/23：返回指定表（namespace）的 Region 元数据（供 filter_optimizer 做区域级裁剪）。
    ///
    /// 使用 `metas()` 而非 `sealed_regions()`——因为 Open region 在 append 时也实时
    /// 更新 field_zone（manager/ops.rs:170），所以内存模式下也能提供 ZoneMap 数据。
    /// 只返回该表（ns_id）有 ZoneMap 数据的 region。
    ///
    /// 🟠-22 修复：使用 `field_zones_by_ns`（按 namespace 隔离）而非跨表聚合的 `field_zone`，
    /// 避免表 A 的 ZoneMap 被表 B 的同名字段数据污染导致误放行。
    pub(crate) fn sealed_region_metas_impl(
        &self,
        table: &str,
    ) -> PksResult<Vec<SealedRegionMeta>> {
        // 先查该表的 ns_id，用于按 namespace 隔离 ZoneMap
        let ns_id = match self.engine.namespace_id(table) {
            Ok(id) => id,
            Err(_) => return Ok(Vec::new()), // 表不存在，返回空
        };
        let metas = self.engine.regions.metas();
        let result = metas
            .into_iter()
            .filter_map(|meta| {
                // 只取该 namespace 的 ZoneMap（🟠-22 修复跨表污染）
                let zone = meta.field_zones_by_ns.get(&ns_id)?;
                if zone.fields.is_empty() {
                    return None;
                }
                let field_ranges: HashMap<String, (Option<f64>, Option<f64>)> = zone
                    .fields
                    .iter()
                    .map(|(field, range)| (field.clone(), (range.min, range.max)))
                    .collect();
                Some(SealedRegionMeta {
                    region_id: meta.id as u32,
                    field_ranges,
                })
            })
            .collect();
        Ok(result)
    }

    /// 🟠-23：在候选 Region 集合上执行过滤扫描。
    ///
    /// 使用 engine.for_each_value_in_regions 只扫描候选 Region 内的行，
    /// 再用 filter_rows 做精确过滤。候选集为空时直接返回空结果。
    pub(crate) fn scan_filtered_in_regions_impl(
        &self,
        table: &str,
        filters: &HashMap<String, serde_json::Value>,
        candidate_region_ids: &[u32],
    ) -> PksResult<Vec<Row>> {
        if candidate_region_ids.is_empty() {
            return Ok(Vec::new());
        }
        if filters.is_empty() {
            // 无过滤但指定了候选区域：扫描候选区域全部行
            return self.scan_in_regions(table, candidate_region_ids);
        }

        let rows = self.scan_in_regions(table, candidate_region_ids)?;
        Ok(filter_rows(rows, filters))
    }

    /// 只扫描指定候选 Region 内的行（不过滤）。
    fn scan_in_regions(
        &self,
        table: &str,
        candidate_region_ids: &[u32],
    ) -> PksResult<Vec<Row>> {
        let candidates: HashSet<u16> = candidate_region_ids.iter().map(|&id| id as u16).collect();
        let shared_fn =
            crate::storage::bitcask_backend::utils::get_field_names(table, &self.entity_graph_arc());
        let mut rows: Vec<Row> = Vec::new();

        self.engine
            .for_each_value_in_regions(table, &candidates, |value_bytes| {
                if let Some(row) =
                    crate::storage::bitcask_backend::serialize::deserialize_row_shared(
                        value_bytes,
                        &shared_fn,
                    )
                {
                    rows.push(row);
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }
}

#[cfg(test)]
mod region_prune_tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use crate::storage::pks_backend::StorageBackend;

    /// 🟠-22/23：验证内存模式下 sealed_region_metas 返回有 ZoneMap 数据的 region。
    ///
    /// 内存模式所有 region 都是 Open 状态，但 append 时实时更新 field_zone（ops.rs:170）。
    /// 修复前 sealed_regions() 只返回 Sealed → 空结果 → filter_optimizer 不触发。
    /// 修复后 metas() 返回所有有 field_zone 数据的 region。
    #[test]
    fn memory_mode_returns_region_metas_with_zone_data() {
        let backend = BitcaskBackend::open_memory().expect("open_memory 失败");

        let entity = EntityDef {
            table_name: "test_zm".to_string(),
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".to_string(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        backend.create_table(&entity).unwrap();

        // 写入数据
        let mut v1 = std::collections::HashMap::new();
        v1.insert("age".to_string(), serde_json::json!(25));
        backend.insert("test_zm", 1, v1).unwrap();

        let mut v2 = std::collections::HashMap::new();
        v2.insert("age".to_string(), serde_json::json!(50));
        backend.insert("test_zm", 2, v2).unwrap();

        // 修复前：sealed_region_metas 返回空（内存模式无 Sealed region）
        // 修复后：返回有 field_zone 数据的 region（含 Open）
        let metas = backend.sealed_region_metas("test_zm").unwrap();
        assert!(
            !metas.is_empty(),
            "内存模式应返回有 ZoneMap 数据的 region（修复前返回空）"
        );

        // 验证返回的 region 有 age 字段的 range
        let has_age = metas.iter().any(|m| m.field_ranges.contains_key("age"));
        assert!(has_age, "应包含 age 字段的 ZoneMap 数据");
    }
}
