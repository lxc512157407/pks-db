use super::*;

/// plan32 G2：干净块的列 buffer → Shared ChunkColumn（Arc 共享，零 gather）。
///
/// 只覆盖 Arrow 同构的 backing（I64/I32/U64/F64/Bool/Str/Decimal128/Date/Time/
/// Timestamp）；窄整数（I8/I16/U8/U16/F32/I4）与罕见 backing（Json/Uuid/IPv/
/// Point/Rect/Bytes）返回 None，由调用方逐行 gather 回退（值映射与 gather 路径
/// 逐一相同：窄整数 widen、Bytes hex——回退语义零偏差）。
/// nulls 共享块级 null_bitmap 的 Arc 化拷贝（O(n) bool 拷贝，远小于逐值 gather）。
pub(crate) fn shared_chunk_column(
    col_block: &crate::columnar_store::ColumnBlock,
) -> Option<pks_common::storage_backend::ChunkColumn> {
    use crate::columnar_store::types::TypedColumn as TC;
    use pks_common::storage_backend::ChunkColumn;
    use std::sync::Arc;

    // pending 非空（未 finalize / update 过的列）不能共享——调用方已保证，双保险
    if !col_block.pending.is_empty() {
        return None;
    }
    let nulls = std::sync::Arc::new(pks_common::storage_backend::NullMask::new(
        col_block.null_bitmap.clone(),
    ));
    Some(match &col_block.data {
        TC::I64(v) | TC::Time(v) | TC::Timestamp(v) => ChunkColumn::SharedI64 {
            values: Arc::clone(v),
            nulls,
        },
        TC::I32(v) => ChunkColumn::SharedI64 {
            values: Arc::new(v.iter().map(|&x| x as i64).collect()),
            nulls,
        },
        TC::Date(v) => ChunkColumn::SharedI64 {
            values: Arc::new(v.iter().map(|&x| x as i64).collect()),
            nulls,
        },
        TC::U64(_) => {
            // U64 走 gather 产出 ChunkColumn::U64（CompactValue::U64 语义：超大值
            // 在 Arrow 侧转 null）。共享为 I64 会把超大 u64 变负数 i64——语义漂移，
            // 且 U64 列仅 schemaless 路径产出（罕见），回退 gather 保精确对拍。
            return None;
        }
        TC::F64(v) => ChunkColumn::SharedF64 {
            values: Arc::clone(v),
            nulls,
        },
        TC::Bool(v) => ChunkColumn::SharedBool {
            values: Arc::clone(v),
            nulls,
        },
        TC::Str(v) => ChunkColumn::SharedVarStr {
            buf: Arc::clone(v),
            nulls,
        },
        TC::Decimal128(v, scale) => ChunkColumn::SharedDecimal128 {
            values: Arc::clone(v),
            scale: *scale,
            nulls,
        },
        // 窄整数/罕见 backing：回退 gather（映射语义与 gather_typed_column 相同）
        TC::I4(_)
        | TC::I8(_)
        | TC::I16(_)
        | TC::U8(_)
        | TC::U16(_)
        | TC::U32(_)
        | TC::F32(_)
        | TC::Bytes(_)
        | TC::Json(_)
        | TC::Uuid(_)
        | TC::IPv4(_)
        | TC::IPv6(_)
        | TC::MacAddr(_)
        | TC::Point(_)
        | TC::Rect(_)
        // batch-3：向量不进通用 chunk（ANN 专用路径消费）
        | TC::Vector(_)
        // batch-4：嵌套同裁决（专用 JSON 路径）
        | TC::List(_)
        | TC::Struct(_) => return None,
    })
}

