/// 并行扫描 — rayon 多核并行 + SIMD 单核向量化
///
/// 策略：
///   - PaxBlock 级别并行：每个块独立扫描，结果合并
///   - 优雅降级：块数 <= 4 时单线程（避免线程调度开销）
///   - 列式友好：只读目标列，内存连续，cache 友好
///
/// 性能预期（8 核 CPU）：
///   - 大表扫描：~6x 加速（8 核，考虑调度开销约 75% 效率）
///   - 过滤扫描：~7x 加速（过滤减少数据量，内存带宽不是瓶颈）
///   - 小表（< 4 块）：~1x（单线程，无调度开销）
use crate::storage::pks_backend::Row;
use rayon::iter::{IntoParallelIterator, ParallelIterator};
use serde_json::Value;
use std::collections::HashMap;

/// 并行扫描阈值：块数少于此值用单线程
const PARALLEL_THRESHOLD: usize = 4;

/// 并行全扫描（泛型版本，直接操作 PaxBlock 切片）
///
/// 将块索引按 rayon 分片，每片独立扫描后合并。
/// 自动降级：块数不足时单线程。
pub fn parallel_scan_blocks<F>(num_blocks: usize, scan_fn: F) -> Vec<Row>
where
    F: Fn(usize) -> Vec<Row> + Sync + Send,
{
    if num_blocks < PARALLEL_THRESHOLD {
        return (0..num_blocks).flat_map(scan_fn).collect();
    }

    (0..num_blocks).into_par_iter().flat_map(scan_fn).collect()
}

/// 并行过滤扫描（带候选块索引）
///
/// 预过滤（Aeris/ZoneMap）在调用前执行，
/// 这里只对通过预过滤的块做并行扫描。
pub fn parallel_scan_filtered_blocks<F>(candidate_indices: &[usize], filter_fn: F) -> Vec<Row>
where
    F: Fn(usize) -> Vec<Row> + Sync + Send,
{
    if candidate_indices.len() < PARALLEL_THRESHOLD {
        return candidate_indices
            .iter()
            .copied()
            .flat_map(filter_fn)
            .collect();
    }

    candidate_indices
        .into_par_iter()
        .copied()
        .flat_map(filter_fn)
        .collect()
}

/// 块扫描 trait（用于 trait object 多态）
pub trait BlockScan: Send + Sync {
    fn scan_all_rows(&self, field_names: &[String]) -> Vec<Row>;
    fn scan_projected_rows(&self, col_indices: &[usize], proj_fields: &[String]) -> Vec<Row>;
    fn scan_filtered_rows(
        &self,
        filters: &HashMap<String, Value>,
        field_index: &HashMap<String, usize>,
        field_names: &[String],
    ) -> Vec<Row>;
}

/// CPU 核心数检测
pub fn available_parallelism() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
}

/// 自适应并行阈值
///
/// 根据可用核心数动态调整：
///   - 1-2 核：禁用并行（阈值 = usize::MAX）
///   - 4 核：阈值 4 块
///   - 8+ 核：阈值 2 块（更多核心参与）
pub fn adaptive_threshold() -> usize {
    match available_parallelism() {
        0..=2 => usize::MAX,
        3..=4 => 4,
        _ => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_adaptive_threshold() {
        let threshold = adaptive_threshold();
        assert!(threshold >= 1);
    }

    #[test]
    fn test_parallelism_detection() {
        let cores = available_parallelism();
        assert!(cores >= 1);
    }

    #[test]
    fn test_parallel_scan_blocks() {
        let results = parallel_scan_blocks(10, |i| {
            vec![Row {
                key: i as i64,
                field_names: std::sync::Arc::new(vec!["id".to_string()]),
                values: smallvec::smallvec![crate::storage::pks_backend::CompactValue::I64(
                    i as i64
                )],
            }]
        });
        assert_eq!(results.len(), 10);
    }
}
