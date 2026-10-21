use super::*;
/// plan36 S2：单个磁盘块 → ColumnarChunk（lazy 扫描专用）。
///
/// 懒加载块刚解压即消：无删除（deleted 恒 false）、pending 恒空——eager
/// `scan_columns_impl` 对这种块的唯一合法产出就是「gather」，本函数以同一
/// `gather_typed_column` 走**同一转换器**（差分测试的等价性锚点，不是第二
/// 套实现）。`exclude_keys` = delta 层（WAL replay/后续写入）已覆盖的键——
/// 覆盖语义与 eager 的热区排除一致（stable 旧行剔除，delta 新行由尾块补充）。
/// fields 空 = 全列；fields 含表外列 → 全 Null 列（与 eager 投影语义一致）。
/// pub：诊断工具（examples/q1_q6_phase_timing.rs 分相计时）与外部消费方需要
/// 直接驱动"块 → chunk"转换；转换器本体仍是 `gather_typed_column` 单份实现。
pub fn lazy_block_chunk(
    block: &crate::pax_backend::pax_blocks::PaxBlock,
    entity: &pks_common::entity::EntityDef,
    fields: &[String],
    exclude_keys: &std::collections::HashSet<i64>,
    gin_keep: Option<&std::collections::HashSet<i64>>,
) -> pks_common::storage_backend::ColumnarChunk {
    use pks_common::storage_backend::ChunkColumn;

    let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    let n = block.row_count;
    let col_indices: Vec<usize> = if fields.is_empty() {
        (0..field_names.len()).collect()
    } else {
        fields
            .iter()
            .map(|f| {
                field_names
                    .iter()
                    .position(|nm| nm == f)
                    .unwrap_or(usize::MAX)
            })
            .collect()
    };
    let field_types: Vec<pks_common::entity::FieldType> =
        entity.fields.iter().map(|f| f.field_type.clone()).collect();

    // 行级排除（delta 覆盖键 + C-2 GIN 候选集；空集/无探测 = 恒等序列，
    // 与 eager live 序列同构）。GIN keep 是**必要条件**掩码：不在候选集的行
    // 必假可剪，在候选集的行由 FilterExec 兜底终判。
    let live: Vec<usize> = (0..n)
        .filter(|&o| {
            let k = block.keys[o];
            !exclude_keys.contains(&k) && gin_keep.is_none_or(|s| s.contains(&k))
        })
        .collect();

    // plan38 S3 快路径：无任何行排除（live = 全行恒等）时整列 Arc 共享直出
    // （省 gather 逐值拷贝；TPC-H 全表扫恒命中）。lazy 块解压即消（deleted
    // 恒 false、pending 恒空），天然满足 shared_chunk_column 的干净块前提；
    // backing 不在共享集的列回退 gather，值映射语义零偏差。
    if exclude_keys.is_empty() && gin_keep.is_none() {
        let mut columns: Vec<ChunkColumn> = Vec::with_capacity(col_indices.len());
        let all_rows: Vec<usize> = (0..n).collect();
        for &col_idx in &col_indices {
            if col_idx == usize::MAX || col_idx >= block.columns.len() {
                columns.push(ChunkColumn::Compact(vec![
                    pks_common::value::CompactValue::Null;
                    n
                ]));
                continue;
            }
            match shared_chunk_column(&block.columns[col_idx]) {
                Some(col) => columns.push(col),
                None => columns.push(gather_typed_column(
                    &block.columns[col_idx],
                    &all_rows,
                    &field_types,
                    col_idx,
                )),
            }
        }
        return pks_common::storage_backend::ColumnarChunk {
            keys: block.keys.clone(),
            columns,
            field_names: proj_fields_lazy(fields, field_names),
        };
    }

    let mut columns: Vec<ChunkColumn> = Vec::with_capacity(col_indices.len());
    for &col_idx in &col_indices {
        if col_idx == usize::MAX || col_idx >= block.columns.len() {
            // 投影列不在本块：全 Null（语义与 eager gather 路径一致）
            columns.push(ChunkColumn::Compact(vec![
                pks_common::value::CompactValue::Null;
                live.len()
            ]));
            continue;
        }
        columns.push(gather_typed_column(
            &block.columns[col_idx],
            &live,
            &field_types,
            col_idx,
        ));
    }
    let proj_fields: Vec<String> = proj_fields_lazy(fields, field_names);
    pks_common::storage_backend::ColumnarChunk {
        keys: live.iter().map(|&o| block.keys[o]).collect(),
        columns,
        field_names: proj_fields,
    }
}

/// lazy_block_chunk 的投影字段名（两条路径共用）：fields 空 = 全列。
#[inline]
pub(crate) fn proj_fields_lazy(fields: &[String], field_names: Vec<String>) -> Vec<String> {
    if fields.is_empty() {
        field_names
    } else {
        fields.to_vec()
    }
}

/// 半字节整数列批量 gather（I4 nibble 打包 → I64，符号扩展与 column_get_compact 一致）
pub(crate) fn gather_i4_nibble(
    i4: &crate::columnar_store::types::I4Buffer,
    null_bitmap: &[bool],
    live: &[usize],
) -> pks_common::storage_backend::ChunkColumn {
    use pks_common::storage_backend::ChunkColumn;
    let buf = i4.buf();
    let mut values = Vec::with_capacity(live.len());
    let mut nulls = Vec::with_capacity(live.len());
    for &o in live {
        nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
        let v = if o < i4.len() {
            let packed = buf.get(o / 2).copied().unwrap_or(0);
            let nibble = if o.is_multiple_of(2) {
                (packed >> 4) & 0x0F
            } else {
                packed & 0x0F
            };
            if nibble >= 8 {
                ((nibble as i8) - 16) as i64
            } else {
                nibble as i64
            }
        } else {
            0
        };
        values.push(v);
    }
    ChunkColumn::I64 {
        values,
        nulls: nulls.into(),
    }
}

/// 变长字符串列批量 gather（Str 原文 / Bytes hex 文本 → 单缓冲 VarStr）。
/// fetch 返回该行的字节切片（None 或 null 行 → 空串 + null 标记）。
pub(crate) fn gather_varstr(
    len_hint: usize,
    null_bitmap: &[bool],
    live: &[usize],
    fetch: impl Fn(usize) -> Option<Vec<u8>>,
) -> pks_common::storage_backend::ChunkColumn {
    use pks_common::storage_backend::ChunkColumn;
    let mut bytes = Vec::with_capacity(live.len().min(len_hint) * 16);
    let mut offsets = Vec::with_capacity(live.len() + 1);
    let mut nulls = Vec::with_capacity(live.len());
    offsets.push(0u32);
    for &o in live {
        let is_null = null_bitmap.get(o).copied().unwrap_or(true);
        nulls.push(is_null);
        if !is_null && let Some(b) = fetch(o) {
            bytes.extend_from_slice(&b);
        }
        offsets.push(bytes.len() as u32);
    }
    ChunkColumn::VarStr {
        bytes,
        offsets,
        nulls: nulls.into(),
    }
}

/// 有符号整数列批量 gather（I8~I64/Date/Time/Timestamp → I64）
pub(crate) fn gather_signed<T: Copy>(
    v: &[T],
    null_bitmap: &[bool],
    live: &[usize],
    cast: impl Fn(T) -> i64,
) -> pks_common::storage_backend::ChunkColumn {
    let mut values = Vec::with_capacity(live.len());
    let mut nulls = Vec::with_capacity(live.len());
    for &o in live {
        nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
        values.push(v.get(o).map(|&x| cast(x)).unwrap_or(0));
    }
    pks_common::storage_backend::ChunkColumn::I64 {
        values,
        nulls: nulls.into(),
    }
}

/// 无符号整数列批量 gather（U8~U64 → U64）
pub(crate) fn gather_unsigned<T: Copy>(
    v: &[T],
    null_bitmap: &[bool],
    live: &[usize],
    cast: impl Fn(T) -> u64,
) -> pks_common::storage_backend::ChunkColumn {
    let mut values = Vec::with_capacity(live.len());
    let mut nulls = Vec::with_capacity(live.len());
    for &o in live {
        nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
        values.push(v.get(o).map(|&x| cast(x)).unwrap_or(0));
    }
    pks_common::storage_backend::ChunkColumn::U64 {
        values,
        nulls: nulls.into(),
    }
}

/// 浮点列批量 gather（F32/F64 → F64）
pub(crate) fn gather_f64<T: Copy>(
    v: &[T],
    null_bitmap: &[bool],
    live: &[usize],
    cast: impl Fn(T) -> f64,
) -> pks_common::storage_backend::ChunkColumn {
    let mut values = Vec::with_capacity(live.len());
    let mut nulls = Vec::with_capacity(live.len());
    for &o in live {
        nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
        values.push(v.get(o).map(|&x| cast(x)).unwrap_or(0.0));
    }
    pks_common::storage_backend::ChunkColumn::F64 {
        values,
        nulls: nulls.into(),
    }
}
