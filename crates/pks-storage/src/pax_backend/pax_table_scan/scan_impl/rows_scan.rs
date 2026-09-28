//! 行扫描面（自 scan_impl.rs 1:1 下沉）：scan_all / scan_projected / filtered。

pub(super) use super::PaxTable;
use super::*;
impl super::PaxTable {
    /// 全扫描 — 自适应并行
    ///
    /// evicted 空壳块防御：扫描入口（backend scan* 路径）已通过
    /// promote_warm_blocks(force) 回提，此处空壳块理论不可达。
    /// 若到达（防御失效/新代码绕过回提），跳过并 error 记账——
    /// 跳过即丢行，必须响亮暴露而非 panic（panic 曾是 2026-08-20 的表现）。
    pub fn scan_all(&self) -> Vec<Row> {
        let threshold = adaptive_threshold();

        let mut rows = if self.blocks.len() >= threshold {
            parallel_scan_blocks(self.blocks.len(), |i| {
                let b = &self.blocks[i];
                if b.evicted {
                    tracing::error!(
                        block = i,
                        table = %self.table_name,
                        "scan_all hit an evicted shell block (re-fetch missing) — rows of that block skipped, data incomplete!"
                    );
                    return Vec::new();
                }
                b.scan_rows(&self.field_names)
            })
        } else {
            let mut r = Vec::with_capacity(self.total_rows);
            for (i, block) in self.blocks.iter().enumerate() {
                if block.evicted {
                    tracing::error!(
                        block = i,
                        table = %self.table_name,
                        "scan_all hit an evicted shell block (re-fetch missing) — rows of that block skipped, data incomplete!"
                    );
                    continue;
                }
                r.extend(block.scan_rows(&self.field_names));
            }
            r
        };

        // 扫描缓冲区（Vec<Value> 按 schema 序，零 hash）；
        // Decimal 列归一（与 block 旋转后形态对齐，过滤/聚合/排序语义稳定）
        let dec_cols = self.decimal_col_scales();
        let f64_cols = self.f64_col_indexes();
        for (key, values) in &self.buffer {
            let mut row =
                crate::pax_backend::utils::vec_values_to_row(*key, values, &self.field_names);
            Self::normalize_decimal_row(&dec_cols, &mut row);
            Self::normalize_f64_string_row(&f64_cols, &mut row);
            rows.push(row);
        }

        // 扫描 buffer_compact（CompactValue 二进制路径，DSQP 协议写入未旋转的行）
        let field_names_arc = &self.field_names_arc;
        for (key, cvs) in &self.buffer_compact {
            let mut row =
                crate::pax_backend::utils::compact_slice_to_row(*key, cvs, field_names_arc);
            Self::normalize_decimal_row(&dec_cols, &mut row);
            rows.push(row);
        }

        rows
    }

    /// 投影扫描 — B76: 自适应并行（与 scan_all 一致）
    pub fn scan_projected(&self, fields: &[String]) -> Vec<Row> {
        if fields.is_empty() {
            return self.scan_all();
        }

        // Q3: fields Arc 缓存一次，所有行复用（替代每行 Arc::new(fields.to_vec())）
        let field_names_arc: Arc<Vec<String>> = Arc::new(fields.to_vec());

        let col_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| self.field_index.get(f).copied())
            .collect();

        // B76: 使用与 scan_all 一致的自适应并行扫描（含 evicted 空壳块防御）
        let threshold = adaptive_threshold();
        let mut rows = if self.blocks.len() >= threshold {
            parallel_scan_blocks(self.blocks.len(), |i| {
                let b = &self.blocks[i];
                if b.evicted {
                    tracing::error!(
                        block = i,
                        table = %self.table_name,
                        "scan_projected hit an evicted shell block (re-fetch missing) — rows of that block skipped, data incomplete!"
                    );
                    return Vec::new();
                }
                b.scan_rows_projected(&col_indices, fields)
            })
        } else {
            let mut r = Vec::with_capacity(self.total_rows);
            for (i, block) in self.blocks.iter().enumerate() {
                if block.evicted {
                    tracing::error!(
                        block = i,
                        table = %self.table_name,
                        "scan_projected hit an evicted shell block (re-fetch missing) — rows of that block skipped, data incomplete!"
                    );
                    continue;
                }
                r.extend(block.scan_rows_projected(&col_indices, fields));
            }
            r
        };

        // 缓冲区投影（Vec<Value> 按 schema 序 + CompactValue 二进制路径）
        rows.extend(self.projected_rows_from_buffers(fields, &field_names_arc));

        rows
    }

    /// 投影扫描的缓冲区部分：buffer（JSON 路径）+ buffer_compact（二进制路径）
    /// 按投影字段组装（field_index 零 hash；缺失字段输出 Null）。
    pub(crate) fn projected_rows_from_buffers(
        &self,
        fields: &[String],
        field_names_arc: &Arc<Vec<String>>,
    ) -> Vec<Row> {
        // plan28：投影行的 Decimal 归一按 schema 列号 → 投影列号映射
        let dec_cols: Vec<(usize, u8)> = self
            .decimal_col_scales()
            .into_iter()
            .filter_map(|(idx, scale)| {
                fields
                    .iter()
                    .position(|f| self.field_index.get(f) == Some(&idx))
                    .map(|p| (p, scale))
            })
            .collect();
        let mut rows = Vec::new();
        for (key, vals) in &self.buffer {
            let mut values = smallvec::smallvec![];
            for f in fields {
                let cv = match self.field_index.get(f) {
                    Some(&idx) => vals
                        .get(idx)
                        .map(|v| CompactValue::from_json_value(v.clone()))
                        .unwrap_or(CompactValue::Null),
                    None => CompactValue::Null,
                };
                values.push(cv);
            }
            let mut row = Row {
                key: *key,
                field_names: Arc::clone(field_names_arc),
                values,

             system_values: std::collections::HashMap::new(),

             };
            Self::normalize_decimal_row(&dec_cols, &mut row);
            rows.push(row);
        }
        for (key, cvs) in &self.buffer_compact {
            let mut values = smallvec::smallvec![];
            for f in fields {
                let cv = match self.field_index.get(f) {
                    Some(&idx) => cvs.get(idx).cloned().unwrap_or(CompactValue::Null),
                    None => CompactValue::Null,
                };
                values.push(cv);
            }
            let mut row = Row {
                key: *key,
                field_names: Arc::clone(field_names_arc),
                values,

             system_values: std::collections::HashMap::new(),

             };
            Self::normalize_decimal_row(&dec_cols, &mut row);
            rows.push(row);
        }
        rows
    }

    /// 过滤扫描 — 调度子函数完成 Aeris 筛选、块扫描（SIMD/标量）和缓冲区扫描
    pub fn scan_filtered(&self, filters: &HashMap<String, Value>) -> Vec<Row> {
        self.scan_filtered_impl(filters, None)
    }

    /// 过滤+投影组合扫描 — WHERE 过滤后只组装投影列（跳过不关心的列）
    ///
    /// 例如 `SELECT a, b FROM t WHERE c = 5`：
    /// 过滤条件列 c 直接从 block.columns 读取（与组装解耦），
    /// 命中行只组装 a、b 两列，不读其余列，减少内存分配和 CPU 开销。
    pub fn scan_filtered_projected(
        &self,
        filters: &HashMap<String, Value>,
        fields: &[String],
    ) -> Vec<Row> {
        if fields.is_empty() {
            return self.scan_filtered(filters);
        }
        // 构建投影规格：field_name → column index（与 scan_projected 一致的映射）
        let col_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| self.field_index.get(f).copied())
            .collect();
        let proj = crate::pax_backend::pax_scan_filter::ProjectionSpec {
            col_indices,
            field_names_arc: Arc::new(fields.to_vec()),
        };
        self.scan_filtered_impl(filters, Some(&proj))
    }

    pub(crate) fn scan_filtered_impl(
        &self,
        filters: &HashMap<String, Value>,
        proj: Option<&crate::pax_backend::pax_scan_filter::ProjectionSpec>,
    ) -> Vec<Row> {
        let candidates = self.aeris_candidate_blocks(filters);
        let filter_specs = self.precompute_filter_specs(filters);
        let field_names_arc = Arc::clone(&self.field_names_arc);
        let num_fields = self.field_names.len();

        let threshold = adaptive_threshold();
        let mut rows = if candidates.len() >= threshold {
            parallel_scan_filtered_blocks(&candidates, |i| {
                self.scan_single_block(
                    i,
                    &filter_specs,
                    filters,
                    &field_names_arc,
                    num_fields,
                    proj,
                )
            })
        } else {
            let mut r = Vec::new();
            for &bi in &candidates {
                r.extend(self.scan_single_block(
                    bi,
                    &filter_specs,
                    filters,
                    &field_names_arc,
                    num_fields,
                    proj,
                ));
            }
            r
        };

        // 缓冲区扫描（支持投影）
        rows.extend(match proj {
            Some(spec) => self.scan_buffer_filtered_projected(filters, spec),
            None => self.scan_buffer_filtered(filters),
        });
        rows
    }
}
