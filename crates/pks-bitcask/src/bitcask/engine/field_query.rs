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
