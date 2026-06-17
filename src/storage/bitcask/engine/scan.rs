use super::error::EngineResult;
use crate::storage::bitcask::format;
use crate::storage::bitcask::vlog::{ScanMode, VLogRef};
use crate::storage::secure_record::provider_utils::clear_encrypted_tag;
use serde_json;
use std::time::Instant;

impl super::PksEngine {
    pub fn iter(&self, ns_name: &str) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        self.iter_where(ns_name, |_| true)
    }

    pub fn iter_values(&self, ns_name: &str) -> EngineResult<Vec<Vec<u8>>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let keys: Vec<Vec<u8>> = ns.live_keys.read().iter().cloned().collect();
        let mut result = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, &key)? {
                result.push(value);
            }
        }
        Ok(result)
    }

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
        let header_size = 1 + 2 + 2;
        let read_size = header_size + 256 + 4 + 4096;

        const PREFETCH_DIST: usize = 2;
        for i in 0..sorted_offsets.len() {
            for j in 1..=PREFETCH_DIST {
                if i + j < sorted_offsets.len() {
                    self.regions.prefetch_at(sorted_offsets[i + j]);
                }
            }
            let offset = sorted_offsets[i];
            let _: std::io::Result<()> = self.regions.read_zero_copy(offset, read_size, |slice| {
                if slice.len() < header_size {
                    return;
                }
                let tag = slice[0];
                let record_type = clear_encrypted_tag(tag);
                let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
                if ns_id != expected_ns {
                    return;
                }
                let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;

                if record_type == format::TAG_VLOG_INSERT {
                    let vlog_ref_start = header_size + key_len;
                    let Some(vref) = VLogRef::decode(&slice[vlog_ref_start..]) else {
                        return;
                    };
                    if let Ok(v) = self.vlog.read(&vref) {
                        f(&v);
                    }
                    return;
                }

                if record_type != format::TAG_INSERT {
                    return;
                }

                let value_len_offset = header_size + key_len;
                let value_start = value_len_offset + 4;
                if slice.len() < value_start {
                    return;
                }
                let value_len = u32::from_le_bytes([
                    slice[value_len_offset],
                    slice[value_len_offset + 1],
                    slice[value_len_offset + 2],
                    slice[value_len_offset + 3],
                ]) as usize;
                let value_end = value_start + value_len;
                if slice.len() >= value_end {
                    f(&slice[value_start..value_end]);
                }
            });
        }
        Ok(())
    }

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

    /// A62: 从序列化的行值中提取数值字段
    ///
    /// 简单 JSON 解析：假设字段是 f64 类型，返回字段值
    fn extract_numeric_field(&self, value_bytes: &[u8], field: &str) -> Option<f64> {
        let value: serde_json::Value = serde_json::from_slice(value_bytes).ok()?;
        value.get(field)?.as_f64()
    }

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

        // A62: ZoneMap 区域裁剪 — 当查询值为数值时，用 zone_map_candidates 过滤候选 region
        let zone_candidates: Option<std::collections::HashSet<u16>> =
            if let Some(num) = value.as_f64() {
                let candidates = self.zone_map_candidates(field, num);
                if candidates.is_empty() {
                    // 无任何 region 的 ZoneMap 覆盖该值范围，直接返回空
                    return Ok(Vec::new());
                }
                Some(candidates)
            } else {
                None
            };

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
        let use_zonemap_scan = zone_candidates.is_some() && match_ratio > threshold as f64;

        if use_zonemap_scan {
            // A62: ZoneMap 纯扫描路径（高匹配率场景）
            let _start = Instant::now(); // 暂未使用，待 ZoneMap 扫描路径完整实现后启用
            let num = value.as_f64().unwrap(); // is_some 已保证
            let candidates = zone_candidates.as_ref().unwrap();

            // 估算需要扫描的行数（候选 Region 占总 Region 数的比例 * 总行数）
            let region_ratio = candidates.len() as f64 / self.regions.metas().len().max(1) as f64;
            let estimated_scan_rows = (total_rows as f64 * region_ratio).max(1.0) as usize;

            let _result: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
            self.for_each_value_in_regions(ns_name, candidates, |value_bytes| {
                if let Some(v) = self.extract_numeric_field(value_bytes, field) {
                    if (v - num).abs() < f64::EPSILON {
                        // 提取 key（从 value_bytes 反序列化整个对象后找 key）
                        // 简化：这里假设 value_bytes 包含完整行，需要单独解析 key
                    }
                }
            })?;

            // 注意：for_each_value_in_regions 只给 value_bytes，key 单独存储
            // 当前架构下需要重构接口才能完整返回 (key, value)，先回退到倒排路径
            // ZoneMap 扫描的性能统计留待后续优化
            tracing::debug!(
                match_ratio,
                threshold,
                estimated_scan_rows,
                "A62: 高匹配率查询，ZoneMap 扫描路径待完整实现，回退到倒排路径"
            );
        }

        // A62: 倒排索引路径（低匹配率场景）
        let start = Instant::now();

        // 用 ZoneMap candidates 过滤 matched_ptrs
        let filtered_ptrs: Vec<u64> = if let Some(ref candidates) = zone_candidates {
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
                    "A62: ZoneMap 裁剪了 {} 个不在目标 region 中的结果",
                    before - filtered.len()
                );
            }
            filtered
        } else {
            matched_ptrs.into_iter().collect()
        };

        let mut result = Vec::with_capacity(filtered_ptrs.len());
        for ptr in filtered_ptrs {
            if let Some(value_bytes) = self.read_value_at(ptr, ns.id)? {
                if let Some(key) = self.key_at_offset(ptr, ns.id) {
                    result.push((key, value_bytes));
                }
            }
        }

        // A62: 在线学习更新阈值
        let elapsed = start.elapsed().as_micros() as f32;
        if !result.is_empty() {
            let us_per_row = elapsed / result.len() as f32;
            if let Ok(mut stats) = self.zone_map_stats.lock() {
                // 指数移动平均平滑更新：倒排路径耗时
                let alpha = 0.1; // 学习率
                stats.inverted_avg_us_per_row =
                    stats.inverted_avg_us_per_row * (1.0 - alpha) + us_per_row * alpha;
                stats.samples += 1;

                // 根据公式：阈值 = ZoneMap 每行耗时 / 倒排每行耗时
                // 即当匹配率超过该阈值时，ZoneMap 扫描更快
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
                    "A62: ZoneMap 策略阈值在线更新"
                );
            }
        }

        Ok(result)
    }

    pub fn iter_values_where<F>(
        &self,
        ns_name: &str,
        key_predicate: F,
    ) -> EngineResult<Vec<Vec<u8>>>
    where
        F: Fn(&[u8]) -> bool,
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let keys: Vec<Vec<u8>> = ns
            .live_keys
            .read()
            .iter()
            .filter(|k| key_predicate(k))
            .cloned()
            .collect();
        let mut result = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, &key)? {
                result.push(value);
            }
        }
        Ok(result)
    }

    pub fn iter_where<F>(&self, ns_name: &str, key_predicate: F) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>>
    where
        F: Fn(&[u8]) -> bool,
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let keys: Vec<Vec<u8>> = ns
            .live_keys
            .read()
            .iter()
            .filter(|k| key_predicate(k))
            .cloned()
            .collect();
        let mut result = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, &key)? {
                result.push((key, value));
            }
        }
        Ok(result)
    }
}
