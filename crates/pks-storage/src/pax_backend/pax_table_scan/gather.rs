use super::*;
/// 单列 typed 批量 gather：按 live 行偏移整列收集，每列一次 match 分派。
///
/// 与逐值 `column_get_compact` 的等价性（typed_get_compact 映射的批量版）：
/// - 有符号整数/时间/Decimal128 → I64；无符号整数 → U64；F32/F64 → F64；Bool → Bool
/// - Str → VarStr（原文）；Bytes → VarStr（hex 文本）
/// - Json/Uuid/IPv4/IPv6/MacAddr/Point/Rect → Compact 逐值回退（与旧行为完全一致）
/// - null_bitmap 命中 → nulls[i]=true（typed 路径）/ CompactValue::Null（回退路径）
/// - pending 非空（未 finalize）→ 整列 Compact 逐值回退（column_get_compact 同样回退）
///
/// 列装配的分发头：phys 变体 × null 位图 × pending 状态的组合分发，
/// 每个分支对应一种物理编码，拆分会打散分发表。
#[allow(clippy::cognitive_complexity)]
pub(crate) fn gather_typed_column(
    col_block: &crate::columnar_store::ColumnBlock,
    live: &[usize],
    field_types: &[FieldType],
    col_idx: usize,
) -> pks_common::storage_backend::ChunkColumn {
    use crate::columnar_store::types::TypedColumn as TC;
    use pks_common::storage_backend::ChunkColumn;

    let null_bitmap = &col_block.null_bitmap;
    let n = live.len();

    // 未 finalize（pending 非空）或越界防护：整列逐值回退，语义零偏差
    if !col_block.pending.is_empty() {
        let mut col = Vec::with_capacity(n);
        for &o in live {
            col.push(crate::pax_backend::pax_blocks::column_get_compact(
                col_block, o,
            ));
        }
        return ChunkColumn::Compact(col);
    }

    // Decimal 列：直接读 i128 + scale，不走 typed_get_compact 的 I64 降位
    if col_idx < field_types.len() && matches!(&field_types[col_idx], FieldType::Decimal { .. }) {
        let scale = match &field_types[col_idx] {
            FieldType::Decimal { scale, .. } => *scale,
            _ => 0,
        };
        let TC::Decimal128(v, _) = &col_block.data else {
            // 罕见 backing 非 Decimal128（旧数据或 mixed）→ 逐值回退
            let mut col = Vec::with_capacity(n);
            for &o in live {
                if null_bitmap.get(o).copied().unwrap_or(true) {
                    col.push(pks_common::value::CompactValue::Null);
                } else {
                    col.push(crate::pax_backend::pax_blocks::typed_get_compact(
                        &col_block.data,
                        o,
                    ));
                }
            }
            return ChunkColumn::Compact(col);
        };
        let mut values = Vec::with_capacity(n);
        let mut nulls = Vec::with_capacity(n);
        for &o in live {
            let is_null = null_bitmap.get(o).copied().unwrap_or(true);
            nulls.push(is_null);
            values.push(if is_null { 0 } else { v[o] });
        }
        return ChunkColumn::Decimal128 {
            values,
            scale,
            nulls: nulls.into(),
        };
    }

    match &col_block.data {
        // ── 半字节整数（-8~7 nibble 打包）→ I64 ──
        TC::I4(i4) => gather_i4_nibble(i4, null_bitmap, live),
        TC::I8(v) => gather_signed(v, null_bitmap, live, |x| x as i64),
        TC::I16(v) => gather_signed(v, null_bitmap, live, |x| x as i64),
        TC::I32(v) => gather_signed(v, null_bitmap, live, |x| x as i64),
        TC::I64(v) => gather_signed(v, null_bitmap, live, |x| x),
        // ── 无符号整数族 → U64 ──
        TC::U8(v) => gather_unsigned(v, null_bitmap, live, |x| x as u64),
        TC::U16(v) => gather_unsigned(v, null_bitmap, live, |x| x as u64),
        TC::U32(v) => gather_unsigned(v, null_bitmap, live, |x| x as u64),
        TC::U64(v) => gather_unsigned(v, null_bitmap, live, |x| x),
        // ── 浮点 → F64 ──
        TC::F32(v) => gather_f64(v, null_bitmap, live, |x| x as f64),
        TC::F64(v) => gather_f64(v, null_bitmap, live, |x| x),
        // ── 时间（物理整数）→ I64 ──
        TC::Date(v) => gather_signed(v, null_bitmap, live, |x| x as i64),
        TC::Time(v) => gather_signed(v, null_bitmap, live, |x| x),
        TC::Timestamp(v) => gather_signed(v, null_bitmap, live, |x| x),
        // ── Bool ──
        TC::Bool(v) => {
            let mut values = Vec::with_capacity(n);
            let mut nulls = Vec::with_capacity(n);
            for &o in live {
                nulls.push(null_bitmap.get(o).copied().unwrap_or(true));
                values.push(v.get(o).copied().unwrap_or(false));
            }
            ChunkColumn::Bool {
                values,
                nulls: nulls.into(),
            }
        }
        // ── Str → VarStr（原文）──
        TC::Str(v) => gather_varstr(v.len(), null_bitmap, live, |o| {
            v.get_str(o).map(|s| s.as_bytes().to_vec())
        }),
        // ── Bytes → VarStr（hex 文本，与 typed_get_compact 的 hex 映射一致）──
        TC::Bytes(v) => gather_varstr(v.len(), null_bitmap, live, |o| {
            v.get(o)
                .map(|b| crate::pax_backend::pax_blocks::hex_encode(b).into_bytes())
        }),
        // ── 罕见 backing：逐值回退（typed_get_compact 语义零偏差；
        //    Decimal128 的 I64 降位映射也保持原样，原生 Decimal 载体是后续工作）──
        data @ (TC::Json(_)
        | TC::Decimal128(_, _)
        | TC::Uuid(_)
        | TC::IPv4(_)
        | TC::IPv6(_)
        | TC::MacAddr(_)
        | TC::Point(_)
        | TC::Rect(_)
        // batch-3：向量 gather 走 JSON 文本占位（通用行读兼容；ANN 专用路径不经过此处）
        // batch-4：嵌套同口径（typed_get_compact Json 文本）
        | TC::Vector(_) | TC::List(_) | TC::Struct(_)) => {
            let mut col = Vec::with_capacity(n);
            for &o in live {
                if null_bitmap.get(o).copied().unwrap_or(true) {
                    col.push(CompactValue::Null);
                } else {
                    col.push(crate::pax_backend::pax_blocks::typed_get_compact(data, o));
                }
            }
            ChunkColumn::Compact(col)
        }
    }
}
