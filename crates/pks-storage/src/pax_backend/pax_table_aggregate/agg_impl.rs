pub(super) use super::PaxTable;
use super::*;
impl super::PaxTable {
    // ════════════════════════════════════════════════════════════════
    // COUNT(*) — O(1)，直接读 total_rows 减去 deleted 计数
    // ════════════════════════════════════════════════════════════════

    /// 总行数（排除已删除行，包含 buffer 中未旋转行）
    pub fn aggregate_count(&self) -> usize {
        let block_count: usize = self
            .blocks
            .iter()
            .map(|b| b.row_count - b.deleted.iter().filter(|&&d| d).count())
            .sum();
        block_count + self.buffer.len() + self.buffer_compact.len()
    }

    // ════════════════════════════════════════════════════════════════
    // SUM — 遍历 typed buffer 直接求和，零 CompactValue 物化
    // ════════════════════════════════════════════════════════════════

    /// 列求和（数值列：I64/F64），跳过 deleted 行和 null 值
    pub fn aggregate_sum(&self, field_name: &str) -> Option<f64> {
        let col_idx = self.field_index.get(field_name)?;
        let mut total = 0.0f64;

        for block in &self.blocks {
            if *col_idx >= block.columns.len() {
                continue;
            }
            let col = &block.columns[*col_idx];
            if block_has_deleted(block) {
                total += sum_block_skip_deleted(col, block);
            } else {
                total += col.sum_numeric();
            }
        }

        // buffer（Vec<Value>）中的行
        for (_, vals) in &self.buffer {
            if let Some(v) = vals.get(*col_idx) {
                total += value_to_f64(v);
            }
        }

        // buffer_compact（CompactValue）中的行
        for (_, cvs) in &self.buffer_compact {
            if let Some(cv) = cvs.get(*col_idx) {
                total += compact_to_f64(cv);
            }
        }

        Some(total)
    }

    // ════════════════════════════════════════════════════════════════
    // MIN — 块级 zone_map 裁剪 + 行级回退
    // ════════════════════════════════════════════════════════════════

    /// 列最小值
    ///
    /// 快路径：I64/F64 列优先用 zone_map.min 做块级归约（零扫描），
    /// 有 deleted 行时回退到逐行扫描。
    pub fn aggregate_min(&self, field_name: &str) -> Option<ColumnValue> {
        let col_idx = self.field_index.get(field_name)?;
        let mut best: Option<ColumnValue> = None;

        for block in &self.blocks {
            if *col_idx >= block.columns.len() {
                continue;
            }
            let col = &block.columns[*col_idx];

            if block_has_deleted(block) {
                // 有 deleted 行：必须逐行扫描
                best = pick_smaller(best, scan_block_min(col, block));
            } else if let Some(ref zm) = col.zone_map {
                // 快路径：zone_map 直接取 min
                best = pick_smaller(best, Some(zm.min.clone()));
            } else {
                // 无 zone_map，回退逐行
                best = pick_smaller(best, col.min_value());
            }
        }

        // buffer 行
        best = fold_value_buffer(best, *col_idx, &self.buffer, pick_smaller);
        // buffer_compact 行
        best = fold_compact_buffer(best, *col_idx, &self.buffer_compact, pick_smaller);

        best
    }

    // ════════════════════════════════════════════════════════════════
    // MAX — 块级 zone_map 裁剪 + 行级回退
    // ════════════════════════════════════════════════════════════════

    /// 列最大值
    pub fn aggregate_max(&self, field_name: &str) -> Option<ColumnValue> {
        let col_idx = self.field_index.get(field_name)?;
        let mut best: Option<ColumnValue> = None;

        for block in &self.blocks {
            if *col_idx >= block.columns.len() {
                continue;
            }
            let col = &block.columns[*col_idx];

            if block_has_deleted(block) {
                best = pick_larger(best, scan_block_max(col, block));
            } else if let Some(ref zm) = col.zone_map {
                best = pick_larger(best, Some(zm.max.clone()));
            } else {
                best = pick_larger(best, col.max_value());
            }
        }

        // buffer 行
        best = fold_value_buffer(best, *col_idx, &self.buffer, pick_larger);
        // buffer_compact 行
        best = fold_compact_buffer(best, *col_idx, &self.buffer_compact, pick_larger);

        best
    }

    // ════════════════════════════════════════════════════════════════
    // AVG — SUM / (COUNT - NULL_COUNT)
    // ════════════════════════════════════════════════════════════════

    /// 列平均值
    pub fn aggregate_avg(&self, field_name: &str) -> Option<f64> {
        let col_idx = self.field_index.get(field_name)?;
        let mut total = 0.0f64;
        let mut count = 0usize;

        for block in &self.blocks {
            if *col_idx >= block.columns.len() {
                continue;
            }
            let col = &block.columns[*col_idx];
            if block_has_deleted(block) {
                let (s, c) = sum_count_block_skip_deleted(col, block);
                total += s;
                count += c;
            } else {
                total += col.sum_numeric();
                count += col.count_non_null();
            }
        }

        // buffer
        let (s, c) = sum_count_value_buffer(*col_idx, &self.buffer);
        total += s;
        count += c;

        // buffer_compact
        let (s, c) = sum_count_compact_buffer(*col_idx, &self.buffer_compact);
        total += s;
        count += c;

        if count == 0 {
            None
        } else {
            Some(total / count as f64)
        }
    }
}
