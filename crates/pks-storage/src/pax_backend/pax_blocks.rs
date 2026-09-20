use pks_bitcask::bloom::FieldBloomFilters;
use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::{BLOCK_SIZE, ColumnBlock, ColumnValue};
use pks_common::value::{CompactValue, Row, SmallStr};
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
        // batch-3：向量直读（CompactValue::Vector 原生承载——不再经 JSON 字符串）
        TypedColumn::Vector(v) => v
            .get(row)
            .map(|vec| CompactValue::Vector(vec.clone()))
            .unwrap_or(CompactValue::Null),
        // batch-4：嵌套直读（CompactValue 无嵌套变体——Json 文本中转，
        // 帧层 roundtrip 由 enc 13/14 承担；通用行读消费 JSON）
        TypedColumn::List(v) => v
            .get(row)
            .map(|vals| CompactValue::Json(serde_json::Value::String(format!("{vals:?}"))))
            .unwrap_or(CompactValue::Null),
        TypedColumn::Struct(v) => v
            .get(row)
            .map(|fields| CompactValue::Json(serde_json::Value::String(format!("{fields:?}"))))
            .unwrap_or(CompactValue::Null),
    }
}

// ========================================================================
// 第十四批洼地清偿：typed_get_compact 27 变体直读矩阵。
// ========================================================================
#[cfg(test)]
mod r25_typed_get_compact_matrix_tests {
    use super::*;
    use crate::columnar_store::ColumnValue;

    fn compact_of(vals: Vec<ColumnValue>, row: usize) -> CompactValue {
        let col = ColumnBlock::from_values(vals);
        typed_get_compact(&col.data, row)
    }

    /// 未 finalize 的 pending 回退臂（28-31）+ typed OOB → Null。
    #[test]
    fn r25_pending_fallback_and_oob() {
        let mut col = ColumnBlock::new();
        col.push(ColumnValue::I64(42));
        assert!(matches!(column_get_compact(&col, 0), CompactValue::I64(42)));
        let done = ColumnBlock::from_values(vec![ColumnValue::I64(1)]);
        assert!(matches!(typed_get_compact(&done.data, 9), CompactValue::Null));
    }

    /// I4 nibble：负数符号扩展 + 奇偶 lane + OOB Null。
    #[test]
    fn r25_i4_nibble() {
        let vals = vec![ColumnValue::I4(-8), ColumnValue::I4(7), ColumnValue::I4(-1)];
        assert!(matches!(compact_of(vals.clone(), 0), CompactValue::I64(-8)));
        assert!(matches!(compact_of(vals.clone(), 1), CompactValue::I64(7)));
        assert!(matches!(compact_of(vals.clone(), 2), CompactValue::I64(-1)));
        assert!(matches!(compact_of(vals, 9), CompactValue::Null));
    }

    /// 时间/布尔/日期族臂（OOB 均落 Null）。
    #[test]
    fn r25_time_bool_int_arms() {
        assert!(matches!(
            compact_of(vec![ColumnValue::Time(7)], 0),
            CompactValue::I64(7)
        ));
        assert!(matches!(
            compact_of(vec![ColumnValue::Timestamp(9)], 0),
            CompactValue::I64(9)
        ));
        assert!(matches!(
            compact_of(vec![ColumnValue::Bool(true)], 0),
            CompactValue::Bool(true)
        ));
        assert!(matches!(
            compact_of(vec![ColumnValue::Bool(true)], 5),
            CompactValue::Null
        ));
        assert!(matches!(
            compact_of(vec![ColumnValue::Date(100)], 0),
            CompactValue::I64(100)
        ));
    }

    /// 变长族：Str / Bytes hex / Json 双形态（合法解析 + 解析失败回退串）。
    #[test]
    fn r25_varlen_arms() {
        let s = compact_of(vec![ColumnValue::Str("x".into())], 0);
        assert!(matches!(s, CompactValue::SmallStr(_) | CompactValue::String(_)));
        let b = compact_of(vec![ColumnValue::Bytes(vec![1, 2])], 0);
        assert!(matches!(b, CompactValue::SmallStr(_) | CompactValue::String(_)));
        let j = compact_of(vec![ColumnValue::Json(br#"{"k":1}"#.to_vec())], 0);
        assert!(matches!(j, CompactValue::Json(_)));
        let bad = compact_of(vec![ColumnValue::Json(b"{nope".to_vec())], 0);
        assert!(matches!(bad, CompactValue::SmallStr(_) | CompactValue::String(_)));
        assert!(matches!(
            compact_of(vec![ColumnValue::Str("x".into())], 4),
            CompactValue::Null
        ));
    }

    /// 标识/网络/几何族 → 字符串化 + Decimal128 原生数值变体。
    #[test]
    fn r25_identity_and_geo_arms() {
        for vals in [
            vec![ColumnValue::Uuid(0x0102)],
            vec![ColumnValue::IPv4(0x7F00_0001)],
            vec![ColumnValue::IPv6(1)],
            vec![ColumnValue::MacAddr(0xAABBCCDDEEFF)],
            vec![ColumnValue::Point(1.0, 2.0)],
            vec![ColumnValue::Rect(0.0, 0.0, 3.0, 4.0)],
        ] {
            let c = compact_of(vals, 0);
            assert!(
                matches!(c, CompactValue::SmallStr(_) | CompactValue::String(_)),
                "标识/几何应字符串化"
            );
        }
        assert!(matches!(
            compact_of(vec![ColumnValue::Decimal128(250, 2)], 0),
            CompactValue::Decimal128(250, 2)
        ));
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

#[cfg(test)]
mod pax_blocks_tests {
    use super::*;

    /// typed_get_compact：整数族归一到 I64
    #[test]
    fn typed_get_compact_int_family() {
        use std::sync::Arc;
        assert_eq!(
            typed_get_compact(&TypedColumn::I8(vec![-3]), 0),
            CompactValue::I64(-3)
        );
        assert_eq!(
            typed_get_compact(&TypedColumn::I16(vec![1000]), 0),
            CompactValue::I64(1000)
        );
        assert_eq!(
            typed_get_compact(&TypedColumn::I32(std::sync::Arc::new(vec![-70000])), 0),
            CompactValue::I64(-70000)
        );
        assert_eq!(
            typed_get_compact(&TypedColumn::I64(Arc::new(vec![i64::MIN])), 0),
            CompactValue::I64(i64::MIN)
        );
        assert_eq!(
            typed_get_compact(&TypedColumn::Date(std::sync::Arc::new(vec![19000])), 0),
            CompactValue::I64(19000),
            "Date 物理整数 → I64"
        );
    }

    /// typed_get_compact：无符号族归一到 U64
    #[test]
    fn typed_get_compact_unsigned_family() {
        assert_eq!(
            typed_get_compact(&TypedColumn::U8(vec![255]), 0),
            CompactValue::U64(255)
        );
        assert_eq!(
            typed_get_compact(&TypedColumn::U16(vec![65535]), 0),
            CompactValue::U64(65535)
        );
        assert_eq!(
            typed_get_compact(&TypedColumn::U32(vec![u32::MAX]), 0),
            CompactValue::U64(u32::MAX as u64)
        );
        assert_eq!(
            typed_get_compact(&TypedColumn::U64(std::sync::Arc::new(vec![u64::MAX])), 0),
            CompactValue::U64(u64::MAX)
        );
    }

    /// typed_get_compact：浮点族归一到 F64（F32 widen）
    #[test]
    fn typed_get_compact_float_family() {
        assert_eq!(
            typed_get_compact(&TypedColumn::F32(vec![1.5]), 0),
            CompactValue::F64(1.5)
        );
        assert_eq!(
            typed_get_compact(&TypedColumn::F64(std::sync::Arc::new(vec![0.25])), 0),
            CompactValue::F64(0.25)
        );
    }

    /// typed_get_compact：越界一律 Null
    #[test]
    fn typed_get_compact_out_of_bounds_is_null() {
        assert_eq!(typed_get_compact(&TypedColumn::I64(std::sync::Arc::new(vec![1])), 1), CompactValue::Null);
        assert_eq!(typed_get_compact(&TypedColumn::I8(vec![]), 0), CompactValue::Null);
        assert_eq!(typed_get_compact(&TypedColumn::F32(vec![]), 5), CompactValue::Null);
    }

    /// column_get_compact：null 位图命中 + 越界
    #[test]
    fn column_get_compact_null_and_bounds() {
        let mut col = ColumnBlock::new();
        col.push(ColumnValue::I64(7));
        col.push(ColumnValue::Null);
        col.finalize();
        col.row_count = 2;

        assert_eq!(column_get_compact(&col, 0), CompactValue::I64(7));
        assert_eq!(column_get_compact(&col, 1), CompactValue::Null, "null 位图命中");
        assert_eq!(column_get_compact(&col, 99), CompactValue::Null, "越界 Null");
    }

    /// str_to_compact：短串 SmallStr / 长串 String 双形态
    #[test]
    fn str_to_compact_short_and_long() {
        let short = str_to_compact("hi");
        assert!(matches!(short, CompactValue::SmallStr(_)));
        let long = str_to_compact(&"x".repeat(64));
        assert!(matches!(long, CompactValue::String(_)));
    }

    /// hex_encode 已知向量
    #[test]
    fn hex_encode_vectors() {
        assert_eq!(hex_encode(&[]), "");
        assert_eq!(hex_encode(&[0, 15, 255]), "000fff");
    }

    /// PaxBlock 全链路：rotate_from_rows → scan_rows/get_row
    #[test]
    fn pax_block_rotate_scan_roundtrip() {
        let fields: Vec<String> = vec!["id".into(), "name".into()];
        let mk_row = |k: i64, name: &str| (
            k,
            HashMap::from([
                ("id".to_string(), Value::from(k)),
                ("name".to_string(), Value::from(name)),
            ]),
        );

        let rows = vec![mk_row(1, "a"), mk_row(2, "b"), mk_row(3, "c")];
        let blk = PaxBlock::rotate_from_rows(&rows, &fields);

        assert_eq!(blk.row_count, 3);
        let scanned = blk.scan_rows(&fields);
        assert_eq!(scanned.len(), 3);
        assert_eq!(scanned[0].key, 1);
        // get_row 按下标
        let field_arc: Arc<Vec<String>> = Arc::new(fields.clone());
        let r1 = blk.get_row(1, &field_arc).unwrap();
        assert_eq!(r1.key, 2);
        assert!(blk.get_row(99, &field_arc).is_none());
    }

    /// scan_rows_projected 投影裁剪
    #[test]
    fn pax_block_projected_scan() {
        let fields: Vec<String> = vec!["id".into(), "name".into(), "age".into()];
        let mk = |k: i64| (
            k,
            HashMap::from([
                ("id".to_string(), Value::from(k)),
                ("name".to_string(), Value::from("n")),
                ("age".to_string(), Value::from(20)),
            ]),
        );
        let rows = vec![mk(1), mk(2)];
        let blk = PaxBlock::rotate_from_rows(&rows, &fields);

        // 投影列 0(id) 与 2(age)
        let proj: Vec<String> = vec!["id".into(), "age".into()];
        let out = blk.scan_rows_projected(&[0, 2], &proj);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].field_names.as_ref(), &["id", "age"]);
    }
}

// ═══ 深面批（plan41 洼地收敛轮 B，2026-09-17）：typed_get_compact 变体矩阵 /
// rotate_from_rows 生命周期 / scan_rows_projected / get_row 边界 ═══
#[cfg(test)]
mod pax_blocks_deep_tests {
    use super::*;
    use std::collections::HashMap;

    fn cols(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn typed_get_compact_int_family() {
        let d = TypedColumn::I64(std::sync::Arc::new(vec![1, -2, i64::MAX]));
        assert_eq!(typed_get_compact(&d, 0), CompactValue::I64(1));
        assert_eq!(typed_get_compact(&d, 1), CompactValue::I64(-2));
        assert_eq!(typed_get_compact(&d, 3), CompactValue::Null, "越界 Null");
        let d = TypedColumn::I32(std::sync::Arc::new(vec![7, -7]));
        assert_eq!(typed_get_compact(&d, 0), CompactValue::I64(7));
        assert_eq!(typed_get_compact(&d, 1), CompactValue::I64(-7));
        let d = TypedColumn::I16(vec![300, -300]);
        assert_eq!(typed_get_compact(&d, 0), CompactValue::I64(300));
        let d = TypedColumn::I8(vec![-128, 127]);
        assert_eq!(typed_get_compact(&d, 0), CompactValue::I64(-128));
        assert_eq!(typed_get_compact(&d, 1), CompactValue::I64(127));
    }

    #[test]
    fn typed_get_compact_uint_family_to_u64() {
        let d = TypedColumn::U8(vec![0, 255]);
        assert_eq!(typed_get_compact(&d, 1), CompactValue::U64(255));
        let d = TypedColumn::U16(vec![65535]);
        assert_eq!(typed_get_compact(&d, 0), CompactValue::U64(65535));
        let d = TypedColumn::U32(vec![u32::MAX]);
        assert_eq!(typed_get_compact(&d, 0), CompactValue::U64(u32::MAX as u64));
        let d = TypedColumn::U64(std::sync::Arc::new(vec![u64::MAX]));
        assert_eq!(typed_get_compact(&d, 0), CompactValue::U64(u64::MAX));
    }

    #[test]
    fn typed_get_compact_i4_nibble_packing() {
        // I4：半字节打包，每字节 2 值（-8..7）；row 偶数在高 nibble
        let (d, _nulls) = TypedColumn::from_values(&[
            ColumnValue::I64(1), ColumnValue::I64(2), ColumnValue::I64(-3), ColumnValue::I64(7),
        ]);
        assert_eq!(typed_get_compact(&d, 0), CompactValue::I64(1));
        assert_eq!(typed_get_compact(&d, 1), CompactValue::I64(2));
        assert_eq!(typed_get_compact(&d, 2), CompactValue::I64(-3));
        assert_eq!(typed_get_compact(&d, 3), CompactValue::I64(7));
        assert_eq!(typed_get_compact(&d, 4), CompactValue::Null, "越界");
    }

    #[test]
    fn typed_get_compact_float_temporal_bool_str() {
        let d = TypedColumn::F64(std::sync::Arc::new(vec![2.5]));
        assert_eq!(typed_get_compact(&d, 0), CompactValue::F64(2.5));
        let d = TypedColumn::F32(vec![1.5]);
        assert_eq!(typed_get_compact(&d, 0), CompactValue::F64(1.5));
        let d = TypedColumn::Bool(std::sync::Arc::new(vec![true, false]));
        assert_eq!(typed_get_compact(&d, 0), CompactValue::Bool(true));
        let d = TypedColumn::Date(std::sync::Arc::new(vec![100]));
        assert_eq!(typed_get_compact(&d, 0), CompactValue::I64(100), "Date 物理整型归 I64");
    }

    #[test]
    fn column_get_compact_null_bitmap_priority() {
        // null 位图优先于 typed 值（null 行即使 buffer 有值也返 Null）
        let mut col = ColumnBlock::new();
        col.push(ColumnValue::I64(42));
        col.push(ColumnValue::Null); // 第二行 null（push 自维护 null_bitmap）
        col.finalize();
        assert_eq!(column_get_compact(&col, 0), CompactValue::I64(42));
        assert_eq!(column_get_compact(&col, 1), CompactValue::Null, "null 位图优先");
        assert_eq!(column_get_compact(&col, 99), CompactValue::Null, "offset 越界");
    }

    #[test]
    fn rotate_from_rows_full_lifecycle() {
        let names = cols(&["id", "name"]);
        let mut r1 = HashMap::new();
        r1.insert("id".to_string(), serde_json::json!(1));
        r1.insert("name".to_string(), serde_json::json!("alice"));
        let mut r2 = HashMap::new();
        r2.insert("id".to_string(), serde_json::json!(2));
        r2.insert("name".to_string(), serde_json::Value::Null);
        let b = PaxBlock::rotate_from_rows(&[(1, r1), (2, r2)], &names);
        assert_eq!(b.row_count, 2);
        assert_eq!(b.keys, vec![1, 2]);
        assert!(b.deleted.iter().take(2).all(|d| !d), "旋转块无删除");
        assert!(b.bloom.is_some(), "旋转带 bloom");
        // 名字列 zone_map 已算（finalize 后）
        assert!(b.columns[1].zone_map.is_some());
        // scan_rows 往返
        let back = b.scan_rows(&names);
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].values[1].to_json_value().as_str(), Some("alice"));
        assert_eq!(back[1].values[1], CompactValue::Null);
    }

    #[test]
    fn rotate_from_rows_missing_field_becomes_null() {
        let names = cols(&["a", "b"]);
        let mut r = HashMap::new();
        r.insert("a".to_string(), serde_json::json!(10)); // 缺 b
        let b = PaxBlock::rotate_from_rows(&[(1, r)], &names);
        let back = b.scan_rows(&names);
        assert_eq!(back[0].values[0].to_json_value().as_i64(), Some(10));
        assert_eq!(back[0].values[1], CompactValue::Null, "缺字段 Null");
    }

    #[test]
    fn scan_rows_projected_subset_order() {
        let names = cols(&["x", "y", "z"]);
        let mut r1 = HashMap::new();
        r1.insert("x".to_string(), serde_json::json!(1));
        r1.insert("y".to_string(), serde_json::json!(2));
        r1.insert("z".to_string(), serde_json::json!(3));
        let b = PaxBlock::rotate_from_rows(&[(1, r1)], &names);
        // 投影 [z, x]：顺序按 col_indices
        let proj_fields = cols(&["z", "x"]);
        let rows = b.scan_rows_projected(&[2, 0], &proj_fields);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].values[0].to_json_value().as_i64(), Some(3), "z 在前");
        assert_eq!(rows[0].values[1].to_json_value().as_i64(), Some(1), "x 在后");
    }

    #[test]
    fn scan_rows_skips_deleted() {
        let names = cols(&["v"]);
        let mut r = HashMap::new();
        r.insert("v".to_string(), serde_json::json!(9));
        let mut b = PaxBlock::rotate_from_rows(&[(1, r.clone()), (2, r)], &names);
        b.deleted[0] = true;
        let back = b.scan_rows(&names);
        assert_eq!(back.len(), 1, "删除行不回");
        assert_eq!(back[0].key, 2);
    }

    #[test]
    fn get_row_in_bounds_and_out() {
        let names = cols(&["v"]);
        let mut r1 = HashMap::new();
        r1.insert("v".to_string(), serde_json::json!(11));
        let mut r2 = HashMap::new();
        r2.insert("v".to_string(), serde_json::json!(22));
        let b = PaxBlock::rotate_from_rows(&[(1, r1), (2, r2)], &names);
        let names_arc = std::sync::Arc::new(names);
        assert_eq!(b.get_row(1, &names_arc).unwrap().key, 2);
        assert!(b.get_row(2, &names_arc).is_none(), "越界 None");
        assert!(b.get_row(0, &names_arc).is_some());
    }

    #[test]
    fn new_block_zeroed_state() {
        let b = PaxBlock::new(3);
        assert_eq!(b.row_count, 0);
        assert_eq!(b.columns.len(), 3);
        assert!(b.keys.is_empty());
        assert!(!b.evicted);
        assert!(b.bloom.is_none());
    }
}
