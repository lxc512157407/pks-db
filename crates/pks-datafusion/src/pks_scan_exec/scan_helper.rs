use super::*;
impl PksScanExec {
    /// 单 chunk → 单 batch 流（两种源共用：转换语义只有一份）。
    ///
    /// 惰性转换核心：闭包持有 chunk 所有权，流被 poll 时才调
    /// `columnar_chunk_into_record_batch`（`Buffer::from_vec` 消费 `Vec`）。
    /// 空行 chunk 与旧路径一致地出空 batch（分区在但零行——DataFusion
    /// 对零行 batch 与跳过分区等价处理）。
    pub(crate) fn execute_chunk(&self, chunk: ColumnarChunk, baseline: BaselineMetrics) -> Result<SendableRecordBatchStream> {
        let visible_fields = self.visible_fields.clone();
        let schema = Arc::clone(&self.schema);
        let dyn_filters = self.dyn_filters.clone();
        let fut = async move {
            let _timer = baseline.elapsed_compute().timer();
            let rows = chunk.num_rows();
            if rows == 0 {
                return Ok(RecordBatch::new_empty(schema));
            }
            // 空投影（count(*) 等无列聚合）：0 列 batch 但行数必须保留——
            // RecordBatch::try_new 对 0 列会推断 0 行，count(*) 将数出 0；
            // row_count 显式钉住块行数（行数由 chunk.keys 携带，列数据忽略）。
            if visible_fields.is_empty() {
                return RecordBatch::try_new_with_options(
                    schema,
                    Vec::new(),
                    &RecordBatchOptions::new().with_row_count(Some(rows)),
                )
                .map_err(|e| DataFusionError::ArrowError(Box::new(e), None));
            }
            let batch =
                columnar_chunk_into_record_batch(chunk, &visible_fields, Arc::clone(&schema))
                    .map_err(|e| DataFusionError::ArrowError(Box::new(e), None))?;
            let out = Self::apply_dyn_filters(&dyn_filters, batch);
            baseline.record_output(out.num_rows());
            Ok(out)
        };
        Ok(Box::pin(RecordBatchStreamAdapter::new(
            Arc::clone(&self.schema),
            futures::stream::once(fut),
        )))
    }
}

/// P3（RLS lazy 通道）：chunk 层归属白名单裁剪。
///
/// `_pks_owner` 列必须存在（白名单注入前提 = 表有归属列）；逐行取 VarStr/Compact
/// 现值，不在白名单的行被裁掉。owner 列是 hidden 列（不在 Arrow schema、
/// FilterExec 无法兜底）——此处是权威过滤，任何结构异常都以 Err 终止而非放行。
pub(crate) fn owner_prune_chunk(
    chunk: crate::storage::pks_backend::ColumnarChunk,
    allowed: &[String],
) -> std::result::Result<crate::storage::pks_backend::ColumnarChunk, String> {
    use crate::storage::pks_backend::ChunkColumn;
    let owner_idx = chunk
        .field_names
        .iter()
        .position(|nm| nm == crate::auth::OWNER_FIELD)
        .ok_or_else(|| {
            format!(
                "owner column '{}' missing from chunk (fields={:?})",
                crate::auth::OWNER_FIELD,
                chunk.field_names
            )
        })?;
    let n = chunk.num_rows();
    let allowed_set: std::collections::HashSet<&str> =
        allowed.iter().map(|s| s.as_str()).collect();
    let is_allowed = |i: usize| -> Result<bool, String> {
        let col = chunk
            .columns
            .get(owner_idx)
            .ok_or_else(|| "owner column index out of range".to_string())?;
        match col {
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls,
            } => {
                if nulls.bits().get(i).copied().unwrap_or(true) {
                    return Ok(false); // owner NULL = 无归属，白名单语义下拒绝
                }
                let start = *offsets.get(i).ok_or("offsets underflow")? as usize;
                let end = *offsets.get(i + 1).ok_or("offsets overflow")? as usize;
                let s = std::str::from_utf8(&bytes[start..end]).map_err(|e| e.to_string())?;
                Ok(allowed_set.contains(s))
            }
            ChunkColumn::Compact(vals) => match vals.get(i) {
                Some(crate::storage::pks_backend::CompactValue::SmallStr(s)) => {
                    Ok(allowed_set.contains(s.as_str()))
                }
                Some(crate::storage::pks_backend::CompactValue::String(s)) => {
                    Ok(allowed_set.contains(s.as_str()))
                }
                Some(crate::storage::pks_backend::CompactValue::Null) => Ok(false),
                Some(other) => Err(format!(
                    "owner column has non-string value: {other:?}"
                )),
                None => Ok(false),
            },
            _ => Err("owner column has unsupported chunk variant".to_string()),
        }
    };
    // 快路径：全存活原样返回（零拷贝）
    let mut live: Vec<usize> = Vec::with_capacity(n);
    for i in 0..n {
        if is_allowed(i)? {
            live.push(i);
        }
    }
    if live.len() == n {
        return Ok(chunk);
    }
    crate::datafusion::arrow_conv::prune_chunk_by_rows(&chunk, &live)
        .ok_or_else(|| "prune_chunk_by_rows unsupported for this chunk variant".to_string())
}

