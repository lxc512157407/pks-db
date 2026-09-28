use super::error::EngineResult;
use crate::bitcask::vlog::ScanMode;
use serde_json;
use std::time::Instant;

impl super::PksEngine {
    /// B65: 扫描骨架——获取 ns runtime、按谓词过滤 live_keys、读取每条 value，
    /// 返回匹配的 `(key, value)` 键值对列表。
    ///
    /// [`iter_values`](Self::iter_values) / [`iter_values_where`](Self::iter_values_where)
    /// / [`iter_where`](Self::iter_where) 三个公开方法共享此骨架，仅在最终投影
    /// （是否保留 key、是否使用谓词）上有差异，消除铁律 22 的三处同构重复。
    fn scan_kv_pairs<F>(
        &self,
        ns_name: &str,
        key_predicate: F,
    ) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>>
    where
        F: Fn(&[u8]) -> bool,
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let keys: Vec<Vec<u8>> = ns
            .live_keys
            .collect_all()
            .into_iter()
            .filter(|k| key_predicate(k))
            .collect();
        let mut result = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, &key)? {
                result.push((key, value));
            }
        }
        Ok(result)
    }

    /// 全量迭代指定命名空间下所有存活键值对。
    ///
    /// 该函数返回命名空间内当前所有未被删除的 `(key, value)` 二元组，
    /// 内部委托给 [`iter_where`](Self::iter_where)，使用恒真谓词接受全部 key。
    ///
    /// - `ns_name`：命名空间名称，必须已创建
    ///
    /// # 返回
    ///
    /// 成功返回 `Vec<(key, value)>`；若命名空间不存在则返回 `NamespaceNotFound`。
    pub fn iter(&self, ns_name: &str) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        self.iter_where(ns_name, |_| true)
    }

    /// 全量迭代指定命名空间下所有存活 value（不包含 key）。
    ///
    /// 仅返回 value 字节序列，适合只关心值内容的扫描场景。
    /// 通过 `live_keys` 集合获取 key 列表后逐一读取对应 value。
    ///
    /// - `ns_name`：命名空间名称，必须已创建
    ///
    /// # 返回
    ///
    /// 成功返回 `Vec<value>`；若命名空间不存在则返回 `NamespaceNotFound`。
    pub fn iter_values(&self, ns_name: &str) -> EngineResult<Vec<Vec<u8>>> {
        // B65: 委托 scan_kv_pairs，仅投影 value
        self.scan_kv_pairs(ns_name, |_| true)
            .map(|pairs| pairs.into_iter().map(|(_, v)| v).collect())
    }

    /// 按物理顺序遍历命名空间的所有 value，对每个 value 调用闭包 `f`。
    ///
    /// 与 [`iter_values`](Self::iter_values) 的差异：本函数按 Region 内 offset
    /// 升序遍历，并启用顺序预读（PREFETCH_DIST=2）最大化 eMMC 顺序读吞吐，
    /// 适合无需 key 排序的流式扫描。
    ///
    /// - `ns_name`：命名空间名称
    /// - `f`：对每个 value 字节切片调用的回调
    ///
    /// # 错误
    ///
    /// 命名空间不存在或底层读取失败时返回错误。
    pub fn for_each_value<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        // OPT-1: 全表扫描启用顺序预读，最大化 eMMC 顺序读吞吐
        let _ = self.regions.advise_all(ScanMode::FullScan);
        let _ = self.vlog.advise_access_pattern(ScanMode::FullScan);

        let ns = self.get_ns_runtime(ns_name)?;

        let mut sorted_offsets = ns.index.collect_all_offsets();
        sorted_offsets.sort_unstable();

        let expected_ns = ns.id;
        const PREFETCH_DIST: usize = 2;
        for i in 0..sorted_offsets.len() {
            for j in 1..=PREFETCH_DIST {
                if i + j < sorted_offsets.len() {
                    self.regions.prefetch_at(sorted_offsets[i + j]);
                }
            }
            if let Some(value) = self.read_value_at(sorted_offsets[i], expected_ns)? {
                f(&value);
            }
        }
        Ok(())
    }

    /// ptr 感知逐值遍历（P1-S1，codeview 2026-09-27）：回调携带
    /// (key 字节, value, record_ptr)。与 `for_each_value` 同语义（同
    /// `read_value_at` 读取路径），但直接从索引取 (key → ptr) 对，
    /// 供 rotate 清理在加密/DI 未启用的回退路径也能做 offset re-check。
    pub fn for_each_value_with_ptr<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(&[u8], &[u8], u64),
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let expected_ns = ns.id;
        // 先收集快照再读值：遍历时持分片读锁，read_value_at 走 region IO，
        // 不在锁内做 IO（与 for_each_value 先 collect 再读的形态一致）。
        let mut entries: Vec<(Vec<u8>, u64)> = Vec::new();
        ns.index.for_each_entry(|key, ptr| {
            entries.push((key.to_vec(), ptr));
        });
        entries.sort_unstable_by_key(|(_, ptr)| *ptr);
        for (key, ptr) in entries {
            if let Some(value) = self.read_value_at(ptr, expected_ns)? {
                f(&key, &value, ptr);
            }
        }
        Ok(())
    }

    /// 跨所有 Region 查找字段值落在 `[low, high]` 区间内的记录指针。
    ///
    /// 遍历 `regions.metas()`（含 Active Region），调用各 Region 的
    /// `find_range_sorted` 利用 ZoneMap 裁剪并收集匹配的记录指针。
    /// 返回的指针需通过 [`read_value_at`](Self::read_value_at) 解引用。
    ///
    /// - `field`：用于范围查询的字段名
    /// - `low`：区间下界（含）
    /// - `high`：区间上界（含）
    pub fn find_range_sorted(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        let mut result = Vec::new();
        for meta in self.regions.metas() {
            // 查询所有 region（包括 Active），确保不遗漏最新写入的数据
            if let Some(ptrs) = self.regions.find_range_sorted(meta.id, field, low, high) {
                result.extend(ptrs);
            }
        }
        result
    }

    /// B61: 计算数值查询的 ZoneMap 候选 Region 集合。
    ///
    /// 返回 `Some(set)` 表示数值查询（set 可能为空，空表示无 Region 覆盖该值范围）；
    /// 返回 `None` 表示非数值查询，无需 ZoneMap 过滤。
    fn compute_zone_candidates(
        &self,
        field: &str,
        value: &serde_json::Value,
    ) -> Option<std::collections::HashSet<u16>> {
        value
            .as_f64()
            .map(|num| self.zone_map_candidates(field, num))
    }

    /// B61: 用 ZoneMap 候选 Region 过滤倒排索引匹配的指针列表。
    ///
    /// `zone_candidates` 为 `None` 时（非数值查询）直接返回原始指针；
    /// 为 `Some` 时仅保留落在候选 Region 内的指针，并记录裁剪日志。
    fn filter_ptrs_by_zonemap(
        matched_ptrs: impl IntoIterator<Item = u64>,
        zone_candidates: &Option<std::collections::HashSet<u16>>,
        match_ratio: f64,
        threshold: f32,
    ) -> Vec<u64> {
        // 先将迭代器收集为 Vec，后续需要 len() 和返回 Vec
        let matched_ptrs: Vec<u64> = matched_ptrs.into_iter().collect();
        if let Some(candidates) = zone_candidates {
            let before = matched_ptrs.len();
            let filtered: Vec<u64> = matched_ptrs
                .into_iter()
                .filter(|ptr| {
                    let rid = super::super::region::RegionManager::region_id_of(*ptr);
                    candidates.contains(&rid)
                })
                .collect();
            if filtered.len() < before {
                tracing::debug!(
                    zone_map_filtered = before - filtered.len(),
                    zone_map_remaining = filtered.len(),
                    match_ratio,
                    threshold,
                    "A62: ZoneMap pruned {} results outside the target region",
                    before - filtered.len()
                );
            }
            filtered
        } else {
            matched_ptrs
        }
    }

    /// B61: 将记录指针解引用为 `(key, value)` 键值对列表。
    fn load_ptrs_to_kv(&self, ptrs: &[u64], ns_id: u16) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut result = Vec::with_capacity(ptrs.len());
        for &ptr in ptrs {
            if let Some(value_bytes) = self.read_value_at(ptr, ns_id)?
                && let Some(key) = self.key_at_offset(ptr, ns_id)
            {
                result.push((key, value_bytes));
            }
        }
        Ok(result)
    }

    /// 审查 #2: 更新 ZoneMap 过滤路径的每行耗时（EMA 平滑）。
    ///
    /// 原先 zonemap_avg_us_per_row 恒为初始值 1.0，导致阈值公式
    /// zonemap_avg / inverted_avg 的分子永不变，策略学习单向失效。
    /// 此方法独立采样 ZoneMap 过滤耗时，使阈值真实反映双路径成本对比。
    fn update_zonemap_cost(&self, elapsed_us: f32, rows_scanned: usize) {
        if rows_scanned == 0 {
            return;
        }
        let us_per_row = elapsed_us / rows_scanned as f32;
        if let Ok(mut stats) = self.zone_map_stats.lock() {
            let alpha = 0.1;
            stats.zonemap_avg_us_per_row =
                stats.zonemap_avg_us_per_row * (1.0 - alpha) + us_per_row * alpha;
        }
    }

    /// B61: 在线学习更新 ZoneMap 策略阈值（EMA 平滑）。
    ///
    /// 仅在本次查询有结果时更新，避免空结果拉偏统计量。
    /// 根据公式：阈值 = ZoneMap 每行耗时 / 倒排每行耗时，
    /// 即当匹配率超过该阈值时 ZoneMap 扫描更快。
    fn update_zonemap_threshold(&self, elapsed_us: f32, result_len: usize) {
        if result_len == 0 {
            return;
        }
        let us_per_row = elapsed_us / result_len as f32;
        if let Ok(mut stats) = self.zone_map_stats.lock() {
            // 指数移动平均平滑更新：倒排路径耗时
            let alpha = 0.1; // 学习率
            stats.inverted_avg_us_per_row =
                stats.inverted_avg_us_per_row * (1.0 - alpha) + us_per_row * alpha;
            stats.samples += 1;

            let new_threshold =
                stats.zonemap_avg_us_per_row / stats.inverted_avg_us_per_row.max(0.1);
            // 限制阈值范围 [0.05, 0.8]
            let clamped_threshold = new_threshold.clamp(0.05, 0.8);

            self.zone_map_threshold.store(
                clamped_threshold.to_bits(),
                std::sync::atomic::Ordering::Release,
            );

            tracing::debug!(
                samples = stats.samples,
                inverted_us_per_row = stats.inverted_avg_us_per_row,
                zonemap_us_per_row = stats.zonemap_avg_us_per_row,
                new_threshold = clamped_threshold,
                "A62: ZoneMap policy thresholds updated online"
            );
        }
    }

    /// 按字段值精确查询记录，返回匹配的 `(key, value)` 列表。
    ///
    /// 走倒排索引 + ZoneMap 自适应裁剪路径：
    /// 1. 数值查询时先计算 ZoneMap 候选 Region，无候选直接返回空
    /// 2. 倒排索引 `query_eq` 得到匹配指针，匹配率为 0 则返回空
    /// 3. 用 ZoneMap 候选过滤指针，减少不必要的物理读
    /// 4. 在线学习更新阈值（EMA 平滑），指导下次策略选择
    ///
    /// - `ns_name`：命名空间名称
    /// - `field`：要查询的字段名（必须已建立倒排索引）
    /// - `value`：字段目标值（支持数值与其他类型）
    ///
    /// # 返回
    ///
    /// 成功返回 `Vec<(key, value)>`；命名空间不存在或读取失败返回错误。
    pub fn query_by_field(
        &self,
        ns_name: &str,
        field: &str,
        value: &serde_json::Value,
    ) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        // OPT-1: 范围扫描适度预读，平衡延迟和带宽
        let _ = self.regions.advise_all(ScanMode::RangeScan);

        let ns = self.get_ns_runtime(ns_name)?;
        let total_rows = ns.record_count.load(std::sync::atomic::Ordering::Acquire);

        // 批量导入后 field_indexes 可能不完整（dirty），降级为全扫描
        if ns
            .field_indexes_dirty
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return self.query_by_field_full_scan(&ns, field, value);
        }

        // B61: ZoneMap 区域裁剪 — 当查询值为数值时，用 zone_map_candidates 过滤候选 region
        let zone_candidates = self.compute_zone_candidates(field, value);
        if matches!(&zone_candidates, Some(c) if c.is_empty()) {
            // 无任何 region 的 ZoneMap 覆盖该值范围，直接返回空
            return Ok(Vec::new());
        }

        // A62: 自学习策略选择
        // 先获取倒排匹配结果，计算匹配率
        let matched_ptrs = ns.field_indexes.read().query_eq(field, value);
        if matched_ptrs.is_empty() {
            return Ok(Vec::new());
        }

        let match_ratio = if total_rows > 0 {
            matched_ptrs.len() as f64 / total_rows as f64
        } else {
            0.0
        };

        // A62: 获取当前学习到的最佳阈值（f32 位模式转 f32）
        let threshold_bits = self
            .zone_map_threshold
            .load(std::sync::atomic::Ordering::Acquire);
        let threshold = f32::from_bits(threshold_bits);

        // A62: 策略选择：
        // - 数值查询 + 匹配率 > 阈值 + 有 ZoneMap 候选 → 走 ZoneMap 纯扫描
        // - 否则 → 走倒排索引 + ZoneMap 后过滤
        // H84 修复：原 use_zonemap_scan 分支是未完成的死代码（_result 从未消费，
        // 且执行流必然继续走下方倒排路径），已移除以避免误导。
        // ZoneMap 候选在下方的倒排路径中作为 ptr 过滤器使用。

        // B61: ZoneMap 过滤指针 — 独立计时以更新 zonemap_avg_us_per_row
        // 审查 #2 修复：原先 ZoneMap 过滤耗时被吞进 load_ptrs_to_kv 的 elapsed_us，
        // 导致 zonemap_avg_us_per_row 永远为初始值 1.0，阈值公式分子恒定，策略学习失效。
        let zm_start = Instant::now();
        let filtered_ptrs =
            Self::filter_ptrs_by_zonemap(matched_ptrs, &zone_candidates, match_ratio, threshold);
        let zm_elapsed_us = zm_start.elapsed().as_micros() as f32;
        // 只在有 ZoneMap 候选（实际发生了过滤）时才采样，用过滤前行数分摊耗时
        if zone_candidates.is_some() {
            self.update_zonemap_cost(zm_elapsed_us, filtered_ptrs.len());
        }

        // B61: 加载 kv 对 + 在线学习更新阈值
        let start = Instant::now();
        let result = self.load_ptrs_to_kv(&filtered_ptrs, ns.id)?;
        self.update_zonemap_threshold(start.elapsed().as_micros() as f32, result.len());

        Ok(result)
    }

    /// 批量导入后 field index 不完整时的降级全扫描
    ///
    /// 首次调用时重建 field index（O(n) 扫描），清除 dirty 标志，
    /// 后续查询恢复正常的 O(1) 倒排索引路径。
    fn query_by_field_full_scan(
        &self,
        ns: &super::namespace::NamespaceRuntime,
        field: &str,
        value: &serde_json::Value,
    ) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        if ns
            .field_indexes_dirty
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            let keys = ns.live_keys.collect_all();
            let mut fidx = ns.field_indexes.write();
            fidx.clear();
            for key in &keys {
                if let Some(offset) = ns.index.get(key)
                    && let Ok(Some(value_bytes)) = self.read_value_at(offset, ns.id)
                {
                    fidx.insert_record(&value_bytes, offset);
                }
            }
        }
        let matched_ptrs: Vec<u64> = ns
            .field_indexes
            .read()
            .query_eq(field, value)
            .into_iter()
            .collect();
        if matched_ptrs.is_empty() {
            return Ok(Vec::new());
        }
        self.load_ptrs_to_kv(&matched_ptrs, ns.id)
    }

    /// 迭代命名空间内满足 key 谓词的所有 value（不包含 key）。
    ///
    /// 先用 `key_predicate` 过滤 `live_keys`，再读取匹配 key 对应的 value。
    /// 与 [`iter_values`](Self::iter_values) 的差异：仅返回满足条件的 value。
    ///
    /// - `ns_name`：命名空间名称
    /// - `key_predicate`：对 key 字节切片返回 `bool` 的过滤函数
    ///
    /// # 返回
    ///
    /// 成功返回 `Vec<value>`；命名空间不存在或读取失败返回错误。
    pub fn iter_values_where<F>(
        &self,
        ns_name: &str,
        key_predicate: F,
    ) -> EngineResult<Vec<Vec<u8>>>
    where
        F: Fn(&[u8]) -> bool,
    {
        // B65: 委托 scan_kv_pairs，仅投影 value
        self.scan_kv_pairs(ns_name, key_predicate)
            .map(|pairs| pairs.into_iter().map(|(_, v)| v).collect())
    }

    /// 迭代命名空间内满足 key 谓词的所有 `(key, value)` 键值对。
    ///
    /// 先用 `key_predicate` 过滤 `live_keys`，再读取匹配 key 对应的 value。
    /// [`iter`](Self::iter) 即以恒真谓词委托给本函数。
    ///
    /// - `ns_name`：命名空间名称
    /// - `key_predicate`：对 key 字节切片返回 `bool` 的过滤函数
    ///
    /// # 返回
    ///
    /// 成功返回 `Vec<(key, value)>`；命名空间不存在或读取失败返回错误。
    pub fn iter_where<F>(
        &self,
        ns_name: &str,
        key_predicate: F,
    ) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>>
    where
        F: Fn(&[u8]) -> bool,
    {
        // B65: 直接委托 scan_kv_pairs
        self.scan_kv_pairs(ns_name, key_predicate)
    }
}

// ═══════════════════════════════════════════════════════════════════════
// R4 全量批（plan41-coverage-closure，2026-09-17）：iter/iter_values/
// iter_where 谓词扫描 / for_each_value 回调 / query_by_field 倒排+未知 ns。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod engine_scan_deep_tests {
    use super::*;
    use crate::bitcask::engine::PksEngine;

    fn engine() -> PksEngine {
        PksEngine::open_memory().unwrap()
    }
    fn key(k: i64) -> Vec<u8> {
        k.to_le_bytes().to_vec()
    }
    fn seeded() -> PksEngine {
        let e = engine();
        e.create_namespace("sc").unwrap();
        let pairs: Vec<(Vec<u8>, Vec<u8>)> =
            (1..=10).map(|i| (key(i), format!("val-{i}").into_bytes())).collect();
        e.insert_many("sc", &pairs).unwrap();
        e
    }

    #[test]
    fn iter_returns_all_live_pairs() {
        let e = seeded();
        let all = e.iter("sc").unwrap();
        assert_eq!(all.len(), 10);
        // 值与 key 对应
        for (k, v) in &all {
            let ki = i64::from_le_bytes(k[..].try_into().unwrap());
            assert_eq!(v.as_slice(), format!("val-{ki}").into_bytes().as_slice());
        }
    }

    #[test]
    fn iter_values_projects_values_only() {
        let e = seeded();
        let vals = e.iter_values("sc").unwrap();
        assert_eq!(vals.len(), 10);
        assert!(vals.iter().any(|v| v == b"val-7"));
    }

    #[test]
    fn iter_where_key_predicate_filters() {
        let e = seeded();
        // 偶数 key
        let evens = e
            .iter_where("sc", |k| {
                i64::from_le_bytes(k[..].try_into().unwrap()) % 2 == 0
            })
            .unwrap();
        assert_eq!(evens.len(), 5, "偶数 key 5 个");
        // 谓词恒假 → 空
        let none = e.iter_where("sc", |_| false).unwrap();
        assert!(none.is_empty());
    }

    #[test]
    fn iter_values_where_projection() {
        let e = seeded();
        let vals = e
            .iter_values_where("sc", |k| {
                i64::from_le_bytes(k[..].try_into().unwrap()) > 8
            })
            .unwrap();
        assert_eq!(vals.len(), 2, "key 9,10");
    }

    #[test]
    fn for_each_value_visits_all_rows() {
        let e = seeded();
        let count = std::sync::atomic::AtomicUsize::new(0);
        e.for_each_value("sc", |_v| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
        .unwrap();
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 10);
    }

    #[test]
    fn iter_unknown_namespace_err() {
        let e = engine();
        assert!(e.iter("ghost").is_err());
        assert!(e.iter_values("ghost").is_err());
        assert!(e.query_by_field("ghost", "f", &serde_json::json!(1)).is_err());
    }

    #[test]
    fn query_by_field_empty_result_paths() {
        // 带字段索引的 ns：未命中值 → 空结果（不 panic）
        let e = engine();
        e.create_namespace_with_index("qf", &["v".to_string()]).unwrap();
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = (1..=5)
            .map(|i| (key(i), format!(r#"{{"id":{i},"v":{i}}}"#).into_bytes()))
            .collect();
        e.insert_many("qf", &pairs).unwrap();
        // 未命中值 → 空
        let miss = e.query_by_field("qf", "v", &serde_json::json!(999)).unwrap();
        assert!(miss.is_empty(), "未命中空集");
    }

    #[test]
    fn query_by_field_after_bulk_import_dirty_fallback() {
        // 大批量（>2048）导入置 dirty → query 走 full-scan 降级重建索引
        let e = engine();
        e.create_namespace_with_index("qd", &["v".to_string()]).unwrap();
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = (1..=2100i64)
            .map(|i| (key(i), format!(r#"{{"id":{i},"v":{i}}}"#).into_bytes()))
            .collect();
        e.insert_many("qd", &pairs).unwrap();
        let hit = e.query_by_field("qd", "v", &serde_json::json!(2048)).unwrap();
        assert_eq!(hit.len(), 1, "dirty 降级全扫描仍命中");
        assert_eq!(hit[0].0, key(2048));
    }
}
