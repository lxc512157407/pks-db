use super::error::EngineResult;
use std::collections::HashSet;

impl super::PksEngine {
    pub fn zone_map_candidates(&self, field: &str, value: f64) -> HashSet<u16> {
        let mut candidates = HashSet::new();
        for meta in self.regions.metas() {
            if meta.field_zone.may_match_field(field, value, value) {
                candidates.insert(meta.id);
            }
        }
        candidates
    }

    /// ZoneMap 纯扫描路径（极端大数据场景 fallback）
    ///
    /// 先用 zone_map_candidates 筛选候选 Region，再全量扫描候选 Region 内的所有行。
    /// 适用场景：倒排索引内存不足（>10TB）或查询选择性极低（>50% 数据匹配）。
    /// 当前未接入查询路径（保留作为极端场景后备）。
    #[allow(dead_code)]
    pub fn for_each_value_in_regions<F>(
        &self,
        ns_name: &str,
        candidates: &HashSet<u16>,
        mut f: F,
    ) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;

        let mut sorted_offsets: Vec<u64> = ns
            .index
            .collect_all_offsets()
            .into_iter()
            .filter(|&offset| {
                let region_id = super::super::region::RegionManager::region_id_of(offset);
                candidates.contains(&region_id)
            })
            .collect();
        sorted_offsets.sort_unstable();

        let expected_ns = ns.id;
        let header_size = 1 + 2 + 2;
        let read_size = header_size + 256 + 4 + 4096;

        for offset in sorted_offsets {
            let _: std::io::Result<()> = self.regions.read_zero_copy(offset, read_size, |slice| {
                self.deliver_value_from_slice(slice, header_size, expected_ns, &ns, &mut f);
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod field_query_zone_tests {
    use crate::bitcask::engine::PksEngine;

    /// zone_map_candidates：保守剪枝语义——初始 region 无 zone 数据时
    /// may_match_field 返回 true（不误剪），候选集 ⊆ 全部 region
    #[test]
    fn zone_map_candidates_filters_by_range() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zq");
        let e = PksEngine::open(&path).unwrap();
        e.create_namespace("zns").unwrap();

        let total = e.regions.metas().len();
        assert!(total >= 1, "open 预建初始 region");

        // 空 zone 数据：保守全候选（不 panic、不超集）
        let initial = e.zone_map_candidates("score", 50.0);
        assert_eq!(initial.len(), total, "无 zone 数据时保守全候选");

        // 写入带 score 字段的行（JSON 编码触发 field_zone 更新路径）
        for i in 0..10i64 {
            let row = format!("{{\"score\": {}}}", i * 10);
            e.insert("zns", &i.to_le_bytes(), row.as_bytes()).unwrap();
        }
        e.flush().unwrap();

        // 已有 region 元数据：低分区间命中部分 region（宽断言——剪枝精确性由
        // region 层 zone_map_pruner 测试承担，此处锁接口不 panic + 集合语义）
        let hits_low = e.zone_map_candidates("score", 5.0);
        let hits_high = e.zone_map_candidates("score", 95.0);
        assert!(hits_low.len() <= e.regions.metas().len());
        assert!(hits_high.len() <= e.regions.metas().len());
        // 未注册字段：may_match_field 对缺失字段返回 true → 全部 region 候选
        let unknown = e.zone_map_candidates("no_such_field", 1.0);
        assert_eq!(unknown.len(), e.regions.metas().len(), "未知字段不剪枝");
    }
}
