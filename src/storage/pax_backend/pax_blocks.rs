use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::types::TypedColumn;
use crate::storage::columnar_store::{BLOCK_SIZE, ColumnBlock, ColumnValue};
use crate::storage::pks_backend::{CompactValue, Row, SmallStr};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

// ========================================================================
// typed buffer → CompactValue 直达（零 ColumnValue 中间层）
// ========================================================================

/// 物化快路径：typed buffer 按下标取值直接产 CompactValue（8 变体），
/// 跳过 ColumnValue（28 变体）中转。null_bitmap 命中直接返回 Null。
///
/// pending 非空时（未 finalize 的边缘路径）回退到旧 get+column_value_to_compact。
#[inline]
pub fn column_get_compact(col: &ColumnBlock, offset: usize) -> CompactValue {
    if offset >= col.row_count {
        return CompactValue::Null;
    }
    // null 标记优先
    if col.null_bitmap.get(offset).copied().unwrap_or(false) {
        return CompactValue::Null;
    }
    // 未 finalize 的边缘路径：回退
    if !col.pending.is_empty() {
        return col
            .get(offset)
            .map(|v| super::utils::column_value_to_compact(&v))
            .unwrap_or(CompactValue::Null);
    }
    // 主路径：typed buffer 下标直达
    typed_get_compact(&col.data, offset)
}

/// TypedColumn 下标 → CompactValue（27 变体 → 8 变体，一次 match）
#[inline]
pub(crate) fn typed_get_compact(data: &TypedColumn, row: usize) -> CompactValue {
    match data {
        // 整数（有符号）→ I64
        TypedColumn::I4(i4) => {
            if row >= i4.len() {
                return CompactValue::Null;
            }
            let buf = i4.buf();
            let byte_idx = row / 2;
            let packed = buf[byte_idx];
            let nibble = if row.is_multiple_of(2) {
                (packed >> 4) & 0x0F
            } else {
                packed & 0x0F
            };
            let signed = if nibble >= 8 {
                (nibble as i8) - 16
            } else {
                nibble as i8
            };
            CompactValue::I64(signed as i64)
        }
        TypedColumn::I8(v) => v
            .get(row)
            .map(|&x| CompactValue::I64(x as i64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::I16(v) => v
            .get(row)
            .map(|&x| CompactValue::I64(x as i64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::I32(v) => v
            .get(row)
            .map(|&x| CompactValue::I64(x as i64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::I64(v) => v
            .get(row)
            .copied()
            .map(CompactValue::I64)
            .unwrap_or(CompactValue::Null),
        // 整数（无符号）→ U64
        TypedColumn::U8(v) => v
            .get(row)
            .map(|&x| CompactValue::U64(x as u64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::U16(v) => v
            .get(row)
            .map(|&x| CompactValue::U64(x as u64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::U32(v) => v
            .get(row)
            .map(|&x| CompactValue::U64(x as u64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::U64(v) => v
            .get(row)
            .copied()
            .map(CompactValue::U64)
            .unwrap_or(CompactValue::Null),
        // 浮点 → F64（F32 widen）
        TypedColumn::F32(v) => v
            .get(row)
            .map(|&x| CompactValue::F64(x as f64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::F64(v) => v
            .get(row)
            .copied()
            .map(CompactValue::F64)
            .unwrap_or(CompactValue::Null),
        // 时间（物理整数）→ I64
        TypedColumn::Date(v) => v
            .get(row)
            .map(|&x| CompactValue::I64(x as i64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::Time(v) => v
            .get(row)
            .copied()
            .map(CompactValue::I64)
            .unwrap_or(CompactValue::Null),
        TypedColumn::Timestamp(v) => v
            .get(row)
            .copied()
            .map(CompactValue::I64)
            .unwrap_or(CompactValue::Null),
        // Bool
        TypedColumn::Bool(v) => v
            .get(row)
            .copied()
            .map(CompactValue::Bool)
            .unwrap_or(CompactValue::Null),
        // Str → SmallStr/String（复用现有优化逻辑）
        TypedColumn::Str(v) => match v.get_str(row) {
            Some(s) => str_to_compact(s),
            None => CompactValue::Null,
        },
        // Bytes → String(hex)
        TypedColumn::Bytes(v) => v
            .get(row)
            .map(|b| str_to_compact(&hex_encode(b)))
            .unwrap_or(CompactValue::Null),
        // Json → 解析失败回退 String
        TypedColumn::Json(v) => match v.get(row) {
            Some(b) => serde_json::from_slice::<Value>(b)
                .map(CompactValue::Json)
                .unwrap_or_else(|_| str_to_compact(String::from_utf8_lossy(b).as_ref())),
            None => CompactValue::Null,
        },
        // 定点数 → Decimal128(i128, scale)。plan28 DSQP 补齐：
        // 行路径 scan 物化为数值变体，eval_filter_op/聚合/排序按数值语义消费；
        // buffer 落盘（encode_v3_value）与 gRPC（compact_value_to_json）统一编码为
        // canonical 字符串（"1.01"），与改造前 Str 列线格式一致。
        TypedColumn::Decimal128(v, scale) => v
            .get(row)
            .map_or(CompactValue::Null, |&x| CompactValue::Decimal128(x, *scale)),
        // 标识符 / 网络 → String
        TypedColumn::Uuid(v) => v
            .get(row)
            .map(|&x| str_to_compact(&format!("{:032x}", x)))
            .unwrap_or(CompactValue::Null),
        TypedColumn::IPv4(v) => v
            .get(row)
            .map(|&x| str_to_compact(&format!("{}", x)))
            .unwrap_or(CompactValue::Null),
        TypedColumn::IPv6(v) => v
            .get(row)
            .map(|&x| str_to_compact(&format!("{:032x}", x)))
            .unwrap_or(CompactValue::Null),
        TypedColumn::MacAddr(v) => v
            .get(row)
            .map(|&x| str_to_compact(&format!("{:012x}", x)))
            .unwrap_or(CompactValue::Null),
        // 几何 → String
        TypedColumn::Point(v) => v
            .get(row)
            .map(|p| str_to_compact(&format!("{},{}", p[0], p[1])))
            .unwrap_or(CompactValue::Null),
        TypedColumn::Rect(v) => v
            .get(row)
            .map(|r| str_to_compact(&format!("{},{},{},{}", r[0], r[1], r[2], r[3])))
            .unwrap_or(CompactValue::Null),
    }
}

/// String → SmallStr（≤22B）或 String，复用现有 SmallStr 优化
#[inline]
pub(crate) fn str_to_compact(s: &str) -> CompactValue {
    if let Some(ss) = SmallStr::new(s) {
        CompactValue::SmallStr(ss)
    } else {
        CompactValue::String(s.to_string())
    }
}

/// Q6: 查表 hex 编码（替代逐字节 format!("{:02x}")）
#[inline]
pub(crate) fn hex_encode(b: &[u8]) -> String {
    const HEX_CHARS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(b.len() * 2);
    for byte in b {
        s.push(HEX_CHARS[(byte >> 4) as usize] as char);
        s.push(HEX_CHARS[(byte & 0xf) as usize] as char);
    }
    s
}

// ========================================================================
// PaxBlock — 一个 PAX 块（1024 行，列式存储）
// ========================================================================

/// PAX 块：行旋转后的列式存储单元
#[derive(Clone)]
pub struct PaxBlock {
    /// 主键数组 [block 内的 key]
    pub keys: Vec<i64>,
    /// 每列一个 ColumnBlock，按 field_index 索引
    pub columns: Vec<ColumnBlock>,
    /// 删除标记（true = 已删除）
    pub deleted: Vec<bool>,
    /// 行数
    pub row_count: usize,
    /// 块级 Bloom Filter — 快速排除不包含目标值的块
    pub bloom: Option<FieldBloomFilters>,
    /// 是否已被 TieredStore 淘汰（数据在 Warm 层）
    pub evicted: bool,
    /// M2: 缓存的内存估算（register 时算一次，避免每次 estimate 全列扫描）
    pub estimated_size: usize,
}

impl PaxBlock {
    /// 创建新的空 PAX 块
    pub fn new(num_columns: usize) -> Self {
        PaxBlock {
            keys: Vec::with_capacity(BLOCK_SIZE),
            columns: (0..num_columns).map(|_| ColumnBlock::new()).collect(),
            deleted: vec![false; BLOCK_SIZE],
            row_count: 0,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        }
    }

    /// 从行缓冲区旋转生成 PaxBlock
    pub fn rotate_from_rows(
        rows: &[(i64, HashMap<String, Value>)],
        field_names: &[String],
    ) -> Self {
        let num_rows = rows.len();
        let num_cols = field_names.len();
        let mut block = PaxBlock::new(num_cols);
        block.row_count = num_rows;

        // 初始化列
        block.keys = rows.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        // 按列拆分
        let mut bloom = FieldBloomFilters::new();
        for (col_idx, field_name) in field_names.iter().enumerate() {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;

            for (_, values) in rows.iter() {
                let cv = match values.get(field_name) {
                    Some(v) => super::utils::json_to_column_value(v),
                    None => ColumnValue::Null,
                };

                if let ColumnValue::Str(s) = &cv {
                    bloom.insert(field_name, s, num_rows as u32);
                }

                col.push(cv);
            }

            // 计算 zone_map
            col.finalize();
            col.compute_zone_map();
        }

        block.bloom = Some(bloom);
        block
    }

    /// 批量扫描：列数据直接旋转成行，零中间分配
    pub fn scan_rows(&self, field_names: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_cols = field_names.len();
        let field_names_arc = Arc::new(field_names.to_vec());

        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::SmallVec::with_capacity(num_cols);
            for col_idx in 0..num_cols {
                let cv = if col_idx < self.columns.len() {
                    column_get_compact(&self.columns[col_idx], offset)
                } else {
                    CompactValue::Null
                };
                values.push(cv);
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,
            });
        }

        rows
    }

    /// 批量投影扫描：只读目标列，列数据直接旋转成行
    pub fn scan_rows_projected(&self, col_indices: &[usize], proj_fields: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_proj = col_indices.len();
        let field_names_arc = Arc::new(proj_fields.to_vec());

        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::SmallVec::with_capacity(num_proj);
            for &col_idx in col_indices {
                let cv = if col_idx < self.columns.len() {
                    column_get_compact(&self.columns[col_idx], offset)
                } else {
                    CompactValue::Null
                };
                values.push(cv);
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,
            });
        }

        rows
    }

    /// 点查：从指定行读取所有列，组装成 Row
    pub fn get_row(&self, offset: usize, field_names: &Arc<Vec<String>>) -> Option<Row> {
        if offset >= self.row_count || self.deleted[offset] {
            return None;
        }
        let key = self.keys[offset];
        let mut values = smallvec::smallvec![];
        for (col_idx, _fname) in field_names.iter().enumerate() {
            let cv = if col_idx < self.columns.len() {
                column_get_compact(&self.columns[col_idx], offset)
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        Some(Row {
            key,
            field_names: Arc::clone(field_names),
            values,
        })
    }
}
