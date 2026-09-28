/// 原始二进制字段匹配模块
///
/// 提供在未反序列化的原始字节上进行字段值匹配的能力，
/// 避免完整的 Row 反序列化开销，用于过滤查询加速。
/// 铁律一合规：FORMAT_BINCODE 分支使用自描述二进制格式匹配。
use pks_common::protocol_types::FilterOp;
use pks_common::binary_codec::{
    FORMAT_V2, FORMAT_V3, encode_value_to_bytes, eval_filter_binary, skip_value,
};
use pks_common::entity::FieldType;
use crate::bitcask::format::FORMAT_BINCODE;
use pks_common::value::CompactValue;

use super::fast_scan::skip_v3_typed;
use super::types::match_field_in_self_describing;

/// JSON 字段匹配回退
#[cold]
pub fn raw_field_matches_json(
    bytes: &[u8],
    field: &str,
    _filter_cv: &CompactValue,
    op: &FilterOp,
) -> bool {
    if let Some(field_val) = super::super::utils::extract_field_from_json(bytes, field) {
        pks_common::backend_utils::eval_filter_op(&CompactValue::from_json_value(field_val), op)
    } else {
        false
    }
}

/// 原始二进制字段匹配
///
/// 返回 Some(bool) 表示确定匹配/不匹配，None 表示此操作不支持二进制匹配
/// （如 In/Regex/Like 等），调用方应回退到反序列化+JSON 匹配。
///
/// `field_types` 为 schema 字段类型顺序表（与 `shared_fn` 一一对应），供 V3
/// 无 tag 裸字节按类型跳转使用；V2（带 tag）/BINCODE（自描述）分支不依赖它。
pub fn raw_field_matches_binary_opt(
    bytes: &[u8],
    field: &str,
    filter_cv: &CompactValue,
    op: &FilterOp,
    shared_fn: &[String],
    field_types: &[FieldType],
) -> Option<bool> {
    if bytes.is_empty() {
        return Some(false);
    }
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let data = &bytes[1..];
        if data.len() < 16 {
            return Some(false);
        }
        let bitmap = u64::from_le_bytes(data[8..16].try_into().ok()?);
        let field_idx = match shared_fn.iter().position(|f| f == field) {
            Some(idx) => idx,
            None => return Some(false),
        };
        // 16-🟠-1: V2 bitmap 是 u64（最多 64 位）。field_idx >= 64 时（schema 演化到 >64 字段，
        // 旧 V2 行留在磁盘）shift 越界：debug panic（DoS）/ release 读错 bit（数据损坏）。
        // 与 fast_scan.rs:51 的 `i < 64 &&` 守卫一致。>= 64 的字段按 Null 处理。
        if field_idx >= 64 || (bitmap >> field_idx) & 1 == 0 {
            return Some(matches!(op, FilterOp::IsNull(true)));
        }
        let mut pos = 16;
        for i in 0..field_idx {
            if i < 64 && (bitmap >> i) & 1 == 1 {
                if let Some(size) = skip_value(&data[pos..]) {
                    pos += size;
                } else {
                    return Some(false);
                }
            }
        }
        let op_code = match op {
            FilterOp::Eq(_) => 0,
            FilterOp::Ne(_) => 1,
            FilterOp::Gt(_) => 2,
            FilterOp::Gte(_) => 3,
            FilterOp::Lt(_) => 4,
            FilterOp::Lte(_) => 5,
            _ => return None,
        };
        let mut filter_bytes = Vec::new();
        encode_value_to_bytes(filter_cv, &mut filter_bytes);
        Some(eval_filter_binary(&data[pos..], &filter_bytes, op_code))
    } else if bytes[0] == FORMAT_V3 && bytes.len() > 17 {
        // V3（schema 驱动无 tag）：[flag 1B][key 8B][bitmap 8B][裸 values]。
        // 修复前无 V3 分支：schema-aware 写入产出的 V3 行全部落入 JSON 回退
        // （对二进制必失败 → false），带过滤的 bitcask 查询静默丢数据——
        // 与 fast_scan.rs 投影解码的同款断链（该处已修，此处漏网）。
        // 裸字节无 tag，前序字段必须按 field_types 宽度跳转。
        let data = &bytes[9..];
        if data.len() < 8 {
            return Some(false);
        }
        let bitmap = u64::from_le_bytes(data[0..8].try_into().ok()?);
        let field_idx = match shared_fn.iter().position(|f| f == field) {
            Some(idx) => idx,
            None => return Some(false),
        };
        if field_idx >= 64 || (bitmap >> field_idx) & 1 == 0 {
            return Some(matches!(op, FilterOp::IsNull(true)));
        }
        let op_code = match op {
            FilterOp::Eq(_) => 0,
            FilterOp::Ne(_) => 1,
            FilterOp::Gt(_) => 2,
            FilterOp::Gte(_) => 3,
            FilterOp::Lt(_) => 4,
            FilterOp::Lte(_) => 5,
            _ => return None,
        };
        let mut pos = 8;
        for i in 0..field_idx {
            if i < 64 && (bitmap >> i) & 1 == 1 {
                let ft = field_types.get(i)?;
                skip_v3_typed(ft, data, &mut pos)?;
            }
        }
        let ft = field_types.get(field_idx)?;
        eval_v3_typed(ft, &data[pos..], filter_cv, op_code)
    } else if bytes[0] == FORMAT_BINCODE && bytes.len() > 13 {
        let op_code = match op {
            FilterOp::Eq(_) => 0,
            FilterOp::Ne(_) => 1,
            FilterOp::Gt(_) => 2,
            FilterOp::Gte(_) => 3,
            FilterOp::Lt(_) => 4,
            FilterOp::Lte(_) => 5,
            _ => return None,
        };
        // A-14 修复：VLog 格式为 [FORMAT_BINCODE 1B][key 8B][payload]，
        // match_field_in_self_describing 期望 data 是 payload（不含格式标识和 key），
        // 因此必须跳过前 9 字节，而非仅跳过 1 字节格式标识。
        // 边界也与 row_codec.rs 对齐：bytes.len() > 13（1+8+4=13B 起步）。
        Some(match_field_in_self_describing(
            &bytes[9..],
            field,
            filter_cv,
            op_code,
        ))
    } else {
        Some(raw_field_matches_json(bytes, field, filter_cv, op))
    }
}

/// 原始二进制字段匹配（兼容接口）
pub fn raw_field_matches_binary(
    bytes: &[u8],
    field: &str,
    filter_cv: &CompactValue,
    op: &FilterOp,
    shared_fn: &[String],
    field_types: &[FieldType],
) -> bool {
    raw_field_matches_binary_opt(bytes, field, filter_cv, op, shared_fn, field_types)
        .unwrap_or(false)
}

/// V3 按类型比较：value_bytes 为行内裸编码（`encode_v3_value` 同构——
/// I64/U64/F64 8B LE、Bool 1B、字符串类 4B len + bytes），filter_cv 经同一
/// 映射编码后按原生序比较。V3 无 tag，不能复用 tag-aware 的
/// `eval_filter_binary`/`encode_value_to_bytes`（编码体系不同）。
/// 类型与过滤值组合不认识时返回 `None`（调用方可回退反序列化匹配）。
fn eval_v3_typed(
    ft: &FieldType,
    value_bytes: &[u8],
    filter_cv: &CompactValue,
    op_code: u8,
) -> Option<bool> {
    use std::cmp::Ordering;
    let ord: Ordering = match (ft, filter_cv) {
        (FieldType::I64, CompactValue::I64(v)) => {
            // value_bytes 是行内剩余整段（尾部为后续字段），数值定宽只取前 8B
            let b: [u8; 8] = value_bytes.get(..8)?.try_into().ok()?;
            i64::from_le_bytes(b).cmp(v)
        }
        (FieldType::F64, CompactValue::F64(v)) => {
            let b: [u8; 8] = value_bytes.get(..8)?.try_into().ok()?;
            let f = f64::from_le_bytes(b);
            if f.is_nan() || v.is_nan() {
                return Some(false); // NaN 与任何值比较均不成立，Eq/Ne/Gt/Lt 一律 false
            }
            f.partial_cmp(v)?
        }
        (FieldType::Bool, CompactValue::Bool(v)) => {
            let b = *value_bytes.first()? != 0;
            b.cmp(v)
        }
        (_, CompactValue::String(s)) => {
            // 4B len + bytes；跨类型组合（如 I64 列对 String 过滤值）不认识
            if value_bytes.len() < 4 {
                return None;
            }
            let len = u32::from_le_bytes(value_bytes[..4].try_into().ok()?) as usize;
            let end = 4usize.checked_add(len)?;
            if end > value_bytes.len() {
                return None;
            }
            (value_bytes[4..end]).cmp(s.as_bytes())
        }
        (_, CompactValue::SmallStr(s)) => {
            if value_bytes.len() < 4 {
                return None;
            }
            let len = u32::from_le_bytes(value_bytes[..4].try_into().ok()?) as usize;
            let end = 4usize.checked_add(len)?;
            if end > value_bytes.len() {
                return None;
            }
            (value_bytes[4..end]).cmp(s.as_bytes())
        }
        _ => return None,
    };
    Some(match op_code {
        0 => ord == Ordering::Equal,
        1 => ord != Ordering::Equal,
        2 => ord == Ordering::Greater,
        3 => ord != Ordering::Less,
        4 => ord == Ordering::Less,
        5 => ord != Ordering::Greater,
        _ => return None,
    })
}

#[cfg(test)]
mod field_match_json_tests {
    use super::*;
    use pks_common::value::CompactValue;

    /// JSON 编码行（raw_field_matches_json 的 extract_field_from_json 面向 JSON 字节）
    fn json_row(pairs: &[(&str, serde_json::Value)]) -> Vec<u8> {
        let map: serde_json::Map<String, serde_json::Value> =
            pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        serde_json::to_vec(&serde_json::Value::Object(map)).unwrap()
    }

    #[test]
    fn json_eq_match_and_miss() {
        let data = json_row(&[("id", serde_json::json!(42))]);
        assert!(raw_field_matches_json(&data, "id", &CompactValue::I64(42), &FilterOp::Eq(serde_json::json!(42))));
        assert!(!raw_field_matches_json(&data, "id", &CompactValue::I64(43), &FilterOp::Eq(serde_json::json!(43))));
    }

    #[test]
    fn json_compare_ordering() {
        let data = json_row(&[("v", serde_json::json!(10))]);
        assert!(raw_field_matches_json(&data, "v", &CompactValue::I64(5), &FilterOp::Gt(5.0)));
        assert!(raw_field_matches_json(&data, "v", &CompactValue::I64(20), &FilterOp::Lt(20.0)));
        assert!(raw_field_matches_json(&data, "v", &CompactValue::I64(10), &FilterOp::Gt(5.0)));
    }

    #[test]
    fn missing_field_false() {
        let data = json_row(&[("only", serde_json::json!(1))]);
        // 字段不存在 → false（extract None 分支）
        assert!(!raw_field_matches_json(&data, "ghost", &CompactValue::I64(1), &FilterOp::Eq(serde_json::json!(1))));
    }
}

// R27 补测：field_match binary 路径覆盖（V3 / BINCODE 格式）
// 填补 field_match.rs 26% 覆盖——binary 路径 127 行完全无测
#[cfg(test)]
mod field_match_binary_tests {
    use super::*;
    use super::super::row_codec::serialize_row_safe;
    use pks_common::value::{CompactValue, Row};
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use smallvec::smallvec;

    /// 构造 V3 格式行（schema 可用，字段 ≤64）
    fn v3_row(key: i64, fields: &[(&str, i64)]) -> Vec<u8> {
        let field_names: Vec<String> = fields.iter().map(|(f, _)| f.to_string()).collect();
        let values: Vec<CompactValue> = fields
            .iter()
            .map(|(_, v)| CompactValue::I64(*v))
            .collect();
        let row = Row {
            key,
            field_names: std::sync::Arc::new(field_names),
            values: values.into(),
         system_values: std::collections::HashMap::new()};
        // schema_available=true → V3 格式
        serialize_row_safe(&row, true)
    }

    /// 构造 BINCODE 自描述格式行（schema 不可用）
    fn bincode_row(key: i64, fields: &[(&str, i64)]) -> Vec<u8> {
        let field_names: Vec<String> = fields.iter().map(|(f, _)| f.to_string()).collect();
        let values: Vec<CompactValue> = fields
            .iter()
            .map(|(_, v)| CompactValue::I64(*v))
            .collect();
        let row = Row {
            key,
            field_names: std::sync::Arc::new(field_names),
            values: values.into(),
         system_values: std::collections::HashMap::new()};
        // schema_available=false → BINCODE 格式
        serialize_row_safe(&row, false)
    }

    // ===== V3 格式测试 =====

    #[test]
    fn v3_eq_match_and_miss() {
        let data = v3_row(42, &[("id", 42), ("v", 100)]);
        let shared = vec!["id".to_string(), "v".to_string()];
        let ftypes = vec![FieldType::I64, FieldType::I64];
        // id=42 匹配
        assert!(raw_field_matches_binary_opt(
            &data, "id", &CompactValue::I64(42), &FilterOp::Eq(serde_json::json!(42)),
            &shared, &ftypes
        ).unwrap_or(false));
        // id=99 不匹配
        assert!(!raw_field_matches_binary_opt(
            &data, "id", &CompactValue::I64(99), &FilterOp::Eq(serde_json::json!(99)),
            &shared, &ftypes
        ).unwrap_or(false));
    }

    #[test]
    fn v3_ordering_gt_lt() {
        let data = v3_row(1, &[("score", 85)]);
        let shared = vec!["score".to_string()];
        let ftypes = vec![FieldType::I64];
        // score > 80 → true
        assert!(raw_field_matches_binary_opt(
            &data, "score", &CompactValue::I64(80), &FilterOp::Gt(80.0),
            &shared, &ftypes
        ).unwrap_or(false));
        // score < 90 → true
        assert!(raw_field_matches_binary_opt(
            &data, "score", &CompactValue::I64(90), &FilterOp::Lt(90.0),
            &shared, &ftypes
        ).unwrap_or(false));
        // score > 90 → false
        assert!(!raw_field_matches_binary_opt(
            &data, "score", &CompactValue::I64(90), &FilterOp::Gt(90.0),
            &shared, &ftypes
        ).unwrap_or(false));
    }

    #[test]
    fn v3_gte_lte() {
        let data = v3_row(1, &[("cnt", 50)]);
        let shared = vec!["cnt".to_string()];
        let ftypes = vec![FieldType::I64];
        // cnt >= 50 → true
        assert!(raw_field_matches_binary_opt(
            &data, "cnt", &CompactValue::I64(50), &FilterOp::Gte(50.0),
            &shared, &ftypes
        ).unwrap_or(false));
        // cnt <= 50 → true
        assert!(raw_field_matches_binary_opt(
            &data, "cnt", &CompactValue::I64(50), &FilterOp::Lte(50.0),
            &shared, &ftypes
        ).unwrap_or(false));
    }

    #[test]
    fn v3_ne_match() {
        let data = v3_row(1, &[("x", 10)]);
        let shared = vec!["x".to_string()];
        let ftypes = vec![FieldType::I64];
        // x != 99 → true
        assert!(raw_field_matches_binary_opt(
            &data, "x", &CompactValue::I64(99), &FilterOp::Ne(serde_json::json!(99)),
            &shared, &ftypes
        ).unwrap_or(false));
    }

    #[test]
    fn v3_missing_field_returns_false() {
        let data = v3_row(1, &[("a", 1)]);
        let shared = vec!["a".to_string()];
        let ftypes = vec![FieldType::I64];
        // 不存在的字段
        assert!(!raw_field_matches_binary_opt(
            &data, "ghost", &CompactValue::I64(1), &FilterOp::Eq(serde_json::json!(1)),
            &shared, &ftypes
        ).unwrap_or(false));
    }

    #[test]
    fn v3_neq_missing_field() {
        let data = v3_row(1, &[("a", 1)]);
        let shared = vec!["a".to_string()];
        let ftypes = vec![FieldType::I64];
        // 不存在字段 + Ne 操作 → 不支持，返回 None → false
        // Ne 不支持时会 fallback 回 JSON，预期 false
        assert!(!raw_field_matches_binary_opt(
            &data, "ghost", &CompactValue::I64(1), &FilterOp::Ne(serde_json::json!(1)),
            &shared, &ftypes
        ).unwrap_or(false));
    }

    #[test]
    fn v3_empty_bytes_returns_false() {
        let data: Vec<u8> = vec![];
        let shared = vec!["id".to_string()];
        let ftypes = vec![FieldType::I64];
        assert!(!raw_field_matches_binary_opt(
            &data, "id", &CompactValue::I64(1), &FilterOp::Eq(serde_json::json!(1)),
            &shared, &ftypes
        ).unwrap_or(false));
    }

    // ===== BINCODE 自描述格式测试 =====

    #[test]
    fn bincode_eq_match() {
        let data = bincode_row(42, &[("id", 42)]);
        let shared = vec!["id".to_string()];
        let ftypes = vec![FieldType::I64];
        assert!(raw_field_matches_binary_opt(
            &data, "id", &CompactValue::I64(42), &FilterOp::Eq(serde_json::json!(42)),
            &shared, &ftypes
        ).unwrap_or(false));
    }

    #[test]
    fn bincode_ordering() {
        let data = bincode_row(1, &[("val", 75)]);
        let shared = vec!["val".to_string()];
        let ftypes = vec![FieldType::I64];
        // val > 50 → true
        assert!(raw_field_matches_binary_opt(
            &data, "val", &CompactValue::I64(50), &FilterOp::Gt(50.0),
            &shared, &ftypes
        ).unwrap_or(false));
    }

    // ===== 边界条件 =====

    #[test]
    fn unsupported_op_returns_none() {
        let data = v3_row(1, &[("x", 1)]);
        let shared = vec!["x".to_string()];
        let ftypes = vec![FieldType::I64];
        // Like/In/Regex 等不支持的操作应返回 None（调用方回退到 JSON）
        assert!(raw_field_matches_binary_opt(
            &data, "x", &CompactValue::I64(1), &FilterOp::Like("1".into()),
            &shared, &ftypes
        ).is_none());
    }

    #[test]
    fn too_many_fields_uses_bincode_fallback() {
        // 65 个字段 → 超过 V3 的 64 上限，强制 BINCODE 格式
        let names: Vec<String> = (0..65).map(|i| format!("f{}", i)).collect();
        let pairs: Vec<(&str, i64)> = names.iter().map(|n| (n.as_str(), 5)).collect();
        let data = bincode_row(1, &pairs);
        let shared = names.clone();
        let ftypes: Vec<FieldType> = (0..65).map(|_| FieldType::I64).collect();
        // 能匹配（f0 = 5）
        assert!(raw_field_matches_binary_opt(
            &data, "f0", &CompactValue::I64(5), &FilterOp::Eq(serde_json::json!(5)),
            &shared, &ftypes
        ).unwrap_or(false));
    }
}
