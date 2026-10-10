use super::*;
use crate::entity::{FieldDef, FieldType};
use crate::storage::pks_backend::decimal::parse_decimal_to_i128;
use crate::storage::pks_backend::{CompactValue, Row};
use datafusion::arrow::array::{
    ArrayRef, BinaryArray, BooleanArray, Date32Array, Decimal128Array, Float64Array, Int64Array,
    StringArray, Time64MicrosecondArray, TimestampMicrosecondArray, UInt8Array,
};
use datafusion::arrow::datatypes::{DataType, Field};
use datafusion::arrow::error::Result as ArrowResult;
use datafusion::arrow::record_batch::RecordBatch;
use std::collections::HashMap;
use std::sync::Arc;
/// 从一组 `Row` 构建 `RecordBatch`，列由 `fields` 显式指定（支持投影子集，#2）。
///
/// - schema 取自 `fields_to_schema(fields)`。
/// - 同表所有行共享同一份 `Arc<Vec<String>> field_names`（见 `Row` 文档），
///   因此字段名→值索引的映射只构建一次；即便 `Row.field_names` 顺序与 `fields` 不同也能正确对齐。
/// - 某字段在某行缺失或为 `CompactValue::Null` → 写入 Arrow null。
pub fn rows_to_record_batch(rows: &[Row], fields: &[FieldDef]) -> ArrowResult<RecordBatch> {
    let schema = fields_to_schema(fields);

    // 字段名 → 值索引（同表行共享 field_names，取首行建立一次即可）
    let index_map: HashMap<&str, usize> = rows
        .first()
        .map(|r| {
            r.field_names
                .iter()
                .map(|n| n.as_str())
                .enumerate()
                .map(|(i, n)| (n, i))
                .collect()
        })
        .unwrap_or_default();

    let columns: Vec<ArrayRef> = fields
        .iter()
        .filter(|f| !f.hidden)
        .map(|f| {
            let idx = index_map.get(f.name.as_str()).copied();
            // 收集该列所有行（按 fields 顺序）
            let col_vals: Vec<Option<&CompactValue>> = rows
                .iter()
                .map(|row| idx.and_then(|i| row.values.get(i)).filter(|v| !v.is_null()))
                .collect();
            build_column(&f.field_type, &col_vals)
        })
        .collect();

    RecordBatch::try_new(schema, columns)
}

/// 将 i128 unscaled integer 按 scale 还原为可读十进制字符串。
///
/// `format_decimal_from_i128(123456, 2)` → `"1234.56"`
/// `format_decimal_from_i128(123400, 2)` → `"1234.00"`
/// `format_decimal_from_i128(-1230, 1)` → `"-123.0"`
///
/// 现在委托给 `crate::storage::pks_backend::decimal::format_decimal_i128`。
pub(super) fn format_decimal_from_i128(raw: i128, scale: i8) -> String {
    crate::storage::pks_backend::decimal::format_decimal_i128(raw, scale as u8)
}

/// 按字段类型把一列 `CompactValue` 引用构建成 Arrow `ArrayRef`。
pub(super) fn build_column(ft: &FieldType, values: &[Option<&CompactValue>]) -> ArrayRef {
    // 🎯 辅助函数：解析UUID字符串为字节
    let parse_uuid_from_string = |hex_str: &str| -> Option<Vec<u8>> {
        let hex_str: String = hex_str.chars().filter(|c| *c != '-').collect();
        if hex_str.len() != 32 {
            return None;
        }
        let mut bytes = [0u8; 16];
        for (i, byte) in bytes.iter_mut().enumerate() {
            let byte_str = hex_str.get(i * 2..i * 2 + 2)?;
            *byte = u8::from_str_radix(byte_str, 16).ok()?;
        }
        Some(bytes.to_vec())
    };

    match ft {
        FieldType::I64 => {
            let v: Vec<Option<i64>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_i64()))
                .collect();
            Arc::new(Int64Array::from(v))
        }
        FieldType::F64 => {
            let v: Vec<Option<f64>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_f64()))
                .collect();
            Arc::new(Float64Array::from(v))
        }
        FieldType::String | FieldType::Json => {
            // arrow 55 移除了 StringArray::From<Vec<...>>，改用 FromIterator（collect）。
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| {
                    opt.map(|c| match c {
                        CompactValue::SmallStr(s) => s.as_str().to_string(),
                        CompactValue::String(s) => s.clone(),
                        CompactValue::Json(j) => j.to_string(),
                        other => other.to_string(),
                    })
                })
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Bool => {
            let v: Vec<Option<bool>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_bool()))
                .collect();
            Arc::new(BooleanArray::from(v))
        }
        FieldType::Bytes => {
            // CompactValue 无原生二进制变体。承载口径（plan62 挂账①）：
            // - 纯 ASCII 文本 → UTF-8 bytes（与旧口径一致，普通字符串值不受影响）；
            // - 含 latin1 高半区字符（码位 0x80..=0xFF）→ 逐字符转回同值字节
            //   （写侧 decode_hex_literal 的 latin1 映射逆变换——X'FF' 落库
            //   U+00FF 单字符，读侧还原 [0xFF]；旧 as_bytes 会产出 UTF-8 双字节
            //   [0xC3,0xBF]，hex() 双重编码 "C3BF" ≠ 期望 "FF"）。
            // - 多字节 UTF-8 文本（码位 >0xFF）→ as_bytes（文本透传）。
            let v: Vec<Option<Vec<u8>>> = values
                .iter()
                .map(|opt| {
                    opt.map(|c| {
                        let s = match c {
                            CompactValue::SmallStr(s) => s.as_str().to_string(),
                            CompactValue::String(s) => s.clone(),
                            other => other.to_string(),
                        };
                        if s.chars().any(|ch| ('\u{80}'..='\u{FF}').contains(&ch)) {
                            s.chars().map(|ch| ch as u32 as u8).collect::<Vec<u8>>()
                        } else {
                            s.into_bytes()
                        }
                    })
                })
                .collect();
            Arc::new(v.into_iter().collect::<BinaryArray>())
        }

        // 🎯 新增类型的 Arrow 数组构建（简化处理）
        FieldType::Date => {
            // Date 类型作为 Int32 存储。字符串形态（SQL INSERT 'YYYY-MM-DD' 字面量
            // 从热区 Compact 路径直达此处）按 ISO 解析为 days since epoch——
            // 与 storage 写侧 build_gen_col_temporal / iso_date_to_days 同一语义。
            let v: Vec<Option<i32>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| match c {
                        CompactValue::I64(x) => Some(*x as i32),
                        CompactValue::U64(x) => Some(*x as i32),
                        CompactValue::String(s) => {
                            pks_common::entity::extended_types::ExtendedValue::iso_date_to_days(s)
                        }
                        CompactValue::SmallStr(s) => pks_common::entity::extended_types::ExtendedValue::iso_date_to_days(s.as_str()),
                        _ => None,
                    })
                })
                .collect();
            Arc::new(datafusion::arrow::array::Date32Array::from(v))
        }
        FieldType::Time => {
            // Time 类型作为 Int64 当天微秒存储。字符串形态（'HH:MM:SS[.fff]'、
            // 12h AM/PM）按 read_csv 提升链同款规则解析——字符串非法 → null。
            let v: Vec<Option<i64>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| match c {
                        CompactValue::I64(x) => Some(*x),
                        CompactValue::U64(x) => Some(*x as i64),
                        CompactValue::String(s) => pks_common::entity::extended_types::ExtendedValue::time_str_to_us(s),
                        CompactValue::SmallStr(s) => pks_common::entity::extended_types::ExtendedValue::time_str_to_us(s.as_str()),
                        _ => None,
                    })
                })
                .collect();
            Arc::new(datafusion::arrow::array::Time64MicrosecondArray::from(v))
        }
        FieldType::Timestamp => {
            // Timestamp 类型作为 Int64 存储。字符串形态同 Date 分支（ISO → µs）。
            let v: Vec<Option<i64>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| match c {
                        CompactValue::I64(x) => Some(*x),
                        CompactValue::U64(x) => Some(*x as i64),
                        CompactValue::String(s) => {
                            pks_common::entity::extended_types::ExtendedValue::iso_ts_to_micros(s)
                        }
                        CompactValue::SmallStr(s) => pks_common::entity::extended_types::ExtendedValue::iso_ts_to_micros(s.as_str()),
                        _ => None,
                    })
                })
                .collect();
            // D4（2026-09-22）：微秒口径与 schema 侧一致；ISO 字符串经
            // iso_ts_to_micros 直转（秒×1e6），亚秒部分不再丢失
            Arc::new(
                datafusion::arrow::array::TimestampMicrosecondArray::from(v)
                    .with_timezone_utc(),
            )
        }
        FieldType::Decimal { precision, scale } => {
            // CompactValue 无 Decimal 变体——decimal 存为 CompactValue::String（如 "1234.56"）。
            // 需解析为 i128 unscaled integer（去掉小数点，按 scale 补齐位数），
            // 再构建 Decimal128Array，与 schema 声明的 DataType::Decimal128(p, s) 对齐。
            // 注意：Arrow 的 scale 参数是 i8（可负，虽然 TPC-H 不用），需从 u8 转换。
            //
            // 超域降级（§11.55 PG 语料实锤）：外部 DDL 的 numeric(210,2) 让
            // "构造校验恒在域内"不变量为假——旧代码 unwrap 直接炸掉整个 sweep
            // 进程（ledger 都没写出）。p>38 与 schema 侧同规则降级 Utf8 文本保真。
            // 同理 p==0（MySQL DECIMAL(0,11) 等边缘 DDL）Arrow 拒绝，一并降级。
            if *precision > 38 || *precision < 1 {
                let v: StringArray = values
                    .iter()
                    .map(|opt| opt.map(|c| c.to_string()))
                    .collect();
                return Arc::new(v);
            }
            let p = *precision;
            let s_i8: i8 = *scale as i8;
            let v: Vec<Option<i128>> = values
                .iter()
                .map(|opt| opt.and_then(|c| parse_decimal_to_i128(&c.to_string(), *scale)))
                .collect();
            // p≤38 已由上方边界保证（构造校验+外来 schema 双路径在此收敛）
            let arr = Decimal128Array::from(v)
                .with_precision_and_scale(p, s_i8)
                .unwrap_or_else(|e| panic!("Decimal128(p={p}) 域内构建失败: {e}"));
            Arc::new(arr)
        }
        FieldType::Enum { .. } => {
            // Enum 类型作为字符串存储
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| opt.map(|c| c.to_string()))
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Array { .. } => {
            // Array 类型暂时作为 JSON 字符串存储
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| opt.map(|c| format!("{:?}", c)))
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Struct { .. } => {
            // Struct 类型暂时作为 JSON 字符串存储
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| opt.map(|c| c.to_string()))
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Vector { dim } => {
            // batch-3：向量 → FixedSizeList<Float32>。值承载双形态兼容：
            // CompactValue::Vector（batch-3 起）或 JSON 数组字符串（存量行）；
            // 维度不符/解析失败按 null 行处理（null 占位保持 FixedSizeList 定长）
            let rows: Vec<Option<Vec<f32>>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| {
                        if let Some(f) = c.as_vector() {
                            return Some(f);
                        }
                        parse_vector_storage_text(&c.to_string())
                    })
                })
                .collect();
            let dim_i = *dim as i32;
            let mut flat: Vec<f32> = Vec::with_capacity(rows.len() * dim_i as usize);
            let mut validity: Vec<bool> = Vec::with_capacity(rows.len());
            for row in &rows {
                match row {
                    Some(vals) if vals.len() == dim_i as usize => {
                        flat.extend_from_slice(vals);
                        validity.push(true);
                    }
                    _ => {
                        flat.extend(std::iter::repeat(0.0f32).take(dim_i as usize));
                        validity.push(false);
                    }
                }
            }
            let values_arr = datafusion::arrow::array::Float32Array::from(flat);
            let validity_buf =
                datafusion::arrow::buffer::NullBuffer::from_iter(validity.into_iter());
            Arc::new(
                datafusion::arrow::array::FixedSizeListArray::new(
                    {
                        let f = datafusion::arrow::datatypes::Field::new(
                            "item",
                            datafusion::arrow::datatypes::DataType::Float32,
                            true,
                        );
                        Arc::new(f)
                    },
                    dim_i,
                    Arc::new(values_arr),
                    Some(validity_buf),
                ),
            )
        }
        FieldType::Uuid => {
            // UUID 类型作为 16字节固定二进制存储
            let v: Vec<Option<Vec<u8>>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| {
                        let hex_str = c.to_string();
                        // 尝试解析为UUID字符串
                        parse_uuid_from_string(&hex_str)
                    })
                })
                .collect();
            Arc::new(v.into_iter().collect::<BinaryArray>())
        }
        FieldType::Serial => {
            // Serial 类型作为 Int64 存储
            let v: Vec<Option<i64>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_i64()))
                .collect();
            Arc::new(Int64Array::from(v))
        }
        FieldType::Interval { .. } => {
            // plan54 D11①：Interval 值构建首版 = JSON 文本承载（PG interval
            // 字面量 "1 year 2 mons" / ISO 8601 "P1Y2M" 均可存），Arrow 侧
            // 以 IntervalArray(MonthDayNano) 承接：解析失败按 null 行处理。
            // 解析器接受 "N unit" 序列（unit ∈ year/mon/day/hour/min/sec）
            // 折算三元组：mon/day 直进，时分秒并折 nanos。
            fn parse_interval_months_days_nanos(s: &str) -> Option<(i32, i32, i64)> {
                let mut mons: i64 = 0;
                let mut days: i64 = 0;
                let mut nanos: i64 = 0;
                let mut num: Option<i64> = None;
                for tok in s.split_whitespace() {
                    if let Ok(n) = tok.parse::<i64>() {
                        if num.replace(n).is_some() {
                            return None; // 连续两个裸数字 = 畸形
                        }
                    } else {
                        let n = num.take()?;
                        let t = tok.trim_end_matches(',');
                        let t = t.strip_suffix('s').unwrap_or(t);
                        match t.to_ascii_lowercase().as_str() {
                            "year" | "yr" | "y" => mons += n * 12,
                            "month" | "mon" => mons += n,
                            "day" | "d" => days += n,
                            "hour" | "h" => nanos += n * 3_600_000_000_000,
                            "minute" | "min" | "m" => nanos += n * 60_000_000_000,
                            "second" | "sec" => nanos += n * 1_000_000_000,
                            _ => return None,
                        }
                    }
                }
                num?; // 尾悬数字 = 畸形
                i32::try_from(mons).ok()?;
                i32::try_from(days).ok()?;
                Some((mons as i32, days as i32, nanos))
            }
            let rows: Vec<Option<(i32, i32, i64)>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| parse_interval_months_days_nanos(&c.to_string()))
                })
                .collect();
            // arrow 的 IntervalMonthDayNano 是 NativeType（经 arrow-array types
            // 重导出），Vec<Option<(..)>> 无 From impl——逐行构造 + NullBuffer 显式承载
            use datafusion::arrow::array::types::IntervalMonthDayNano;
            let mut vals: Vec<IntervalMonthDayNano> = Vec::with_capacity(rows.len());
            let mut validity: Vec<bool> = Vec::with_capacity(rows.len());
            for row in &rows {
                match row {
                    Some((m, d, n)) => {
                        vals.push(IntervalMonthDayNano::new(*m, *d, *n));
                        validity.push(true);
                    }
                    None => {
                        vals.push(IntervalMonthDayNano::new(0, 0, 0));
                        validity.push(false);
                    }
                }
            }
            let validity_buf =
                datafusion::arrow::buffer::NullBuffer::from_iter(validity.into_iter());
            Arc::new(
                datafusion::arrow::array::IntervalMonthDayNanoArray::new(
                    vals.into(),
                    Some(validity_buf),
                ),
            )
        }
    }
}
/// 向量存储文本三形态解析（rows_batch 读路径；btree.slt sparsevec 段
/// 数据丢失实锤：`'{}/3'` 稀疏文本走 serde_json 失败 → 静默 NULL）：
/// ① JSON dense 数组 `[0,0,0]`（既有）② PG dense 花括号 `{1,2,3}`
/// ③ sparsevec `{idx:val,...}/dim` → dense 展开。
fn parse_vector_storage_text(s: &str) -> Option<Vec<f32>> {
    if let Ok(v) = serde_json::from_str::<Vec<f32>>(s) {
        return Some(v);
    }
    let t = s.trim();
    if let Some((body, dim_s)) = t.rsplit_once('/') {
        let dim: usize = dim_s.trim().parse().ok()?;
        let body = body.trim().strip_prefix('{')?.strip_suffix('}')?;
        let mut out = vec![0f32; dim];
        if !body.trim().is_empty() {
            for pair in body.split(',') {
                let (idx_s, val_s) = pair.split_once(':')?;
                let idx: usize = idx_s.trim().parse().ok()?;
                if idx < 1 || idx > dim {
                    return None;
                }
                let val: f32 = val_s.trim().parse().ok()?;
                out[idx - 1] = val;
            }
        }
        return Some(out);
    }
    if t.starts_with('{') && t.ends_with('}') {
        let inner = &t[1..t.len() - 1];
        let out: Option<Vec<f32>> = inner
            .split(',')
            .map(|p| p.trim().parse::<f32>().ok())
            .collect();
        return out;
    }
    None
}
