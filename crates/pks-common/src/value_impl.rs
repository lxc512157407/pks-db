//! CompactValue 和 Row 的 trait 实现与辅助方法（Plan34：随 value.rs 自
//! src/storage/pks_backend/compact_value_impl.rs 迁入；类型与其 trait impl
//! 必须同 crate（orphan 规则））

use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

use crate::value::{CompactValue, Row, SmallStr};

// ---------------------------------------------------------------------------
// CompactValue trait implementations
// ---------------------------------------------------------------------------

impl PartialEq for CompactValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (CompactValue::Null, CompactValue::Null) => true,
            (CompactValue::Bool(a), CompactValue::Bool(b)) => a == b,
            (CompactValue::I64(a), CompactValue::I64(b)) => a == b,
            (CompactValue::U64(a), CompactValue::U64(b)) => a == b,
            (CompactValue::F64(a), CompactValue::F64(b)) => a == b,
            (CompactValue::SmallStr(a), CompactValue::SmallStr(b)) => a == b,
            (CompactValue::String(a), CompactValue::String(b)) => a == b,
            (CompactValue::SmallStr(a), CompactValue::String(b)) => a.as_str() == b.as_str(),
            (CompactValue::String(a), CompactValue::SmallStr(b)) => a.as_str() == b.as_str(),
            (CompactValue::Json(a), CompactValue::Json(b)) => a == b,
            // R15 修复：Decimal128 自等比较缺失——(Decimal128,Decimal128) 落
            // `_ => false` 恒不等（与 Time 漏臂同族）。scale 是身份的一部分
            // （尾零承载 scale 语义，见 to_json_value canonical 字符串策略）。
            (CompactValue::Decimal128(a, sa), CompactValue::Decimal128(b, sb)) => {
                a == b && sa == sb
            }
            // A-75 修复：I64 与 U64 跨类型比较时，负数永远不等于无符号数。
            // 原先 `*a as u64 == *b` 会把 I64(-1) 的补码 0xFFFF_FFFF_FFFF_FFFF
            // 视为等于 U64(u64::MAX)，数学上 -1 != 18446744073709551615。
            // 修复：仅当 I64 值非负且转换后相等才返回 true。
            (CompactValue::I64(a), CompactValue::U64(b)) => *a >= 0 && (*a as u64) == *b,
            (CompactValue::U64(a), CompactValue::I64(b)) => *b >= 0 && *a == (*b as u64),
            // BUG-4 修复：I64/U64 与 F64 跨类型比较时，`as f64` 在值 > 2^53 时
            // 丢失精度，导致 I64(2^53+1) == F64(2^53) 返回 true（假阳性）。
            // 修复策略：仅当 F64 是有限整数（fract()==0）时，在 i128/u128 空间
            // 做精确比较，避免 f64 精度丢失。
            (CompactValue::I64(a), CompactValue::F64(b)) => {
                b.is_finite() && b.fract() == 0.0 && *a as i128 == *b as i128
            }
            (CompactValue::U64(a), CompactValue::F64(b)) => {
                b.is_finite() && b.fract() == 0.0 && *b >= 0.0 && *a as u128 == *b as u128
            }
            (CompactValue::F64(a), CompactValue::I64(b)) => {
                a.is_finite() && a.fract() == 0.0 && *a as i128 == *b as i128
            }
            (CompactValue::F64(a), CompactValue::U64(b)) => {
                a.is_finite() && a.fract() == 0.0 && *a >= 0.0 && *a as u128 == *b as u128
            }
            _ => false,
        }
    }
}
// 注意：不实现 Eq，因为 F64 变体的 NaN 不满足 Eq 的自反性契约

impl From<Value> for CompactValue {
    fn from(v: Value) -> Self {
        CompactValue::from_json_value(v)
    }
}

impl From<CompactValue> for Value {
    fn from(v: CompactValue) -> Self {
        v.to_json_value()
    }
}

impl From<i64> for CompactValue {
    fn from(v: i64) -> Self {
        CompactValue::I64(v)
    }
}

impl From<f64> for CompactValue {
    fn from(v: f64) -> Self {
        CompactValue::F64(v)
    }
}

impl From<String> for CompactValue {
    fn from(s: String) -> Self {
        SmallStr::new(&s)
            .map(CompactValue::SmallStr)
            .unwrap_or(CompactValue::String(s))
    }
}

impl From<&str> for CompactValue {
    fn from(s: &str) -> Self {
        SmallStr::new(s)
            .map(CompactValue::SmallStr)
            .unwrap_or(CompactValue::String(s.to_string()))
    }
}

// ---------------------------------------------------------------------------
// Row implementations
// ---------------------------------------------------------------------------

impl Row {
    #[inline]
    pub fn get(&self, field: &str) -> Option<&CompactValue> {
        self.field_names
            .iter()
            .position(|f| f == field)
            // field_names 与 values 等长不变式，get 双保险消除 panic 家族索引
            .and_then(|i| self.values.get(i))
    }

    #[inline]
    pub fn get_mut(&mut self, field: &str) -> Option<&mut CompactValue> {
        self.field_names
            .iter()
            .position(|f| f == field)
            // field_names 与 values 等长不变式，get_mut 双保险消除 panic 家族索引
            .and_then(move |i| self.values.get_mut(i))
    }

    pub fn set(&mut self, field: &str, value: CompactValue) {
        if let Some(i) = self.field_names.iter().position(|f| f == field) {
            // field_names 与 values 等长不变式，get_mut 双保险消除 panic 家族索引
            if let Some(slot) = self.values.get_mut(i) {
                *slot = value;
            } else {
                self.values.push(value);
            }
        } else {
            Arc::make_mut(&mut self.field_names).push(field.to_string());
            self.values.push(value);
        }
    }

    /// 转换为 HashMap<String, Value>（输出边界）
    pub fn into_hashmap(self) -> HashMap<String, Value> {
        match Arc::try_unwrap(self.field_names) {
            Ok(names) => names
                .into_iter()
                .zip(self.values.into_iter().map(|v| v.to_json_value()))
                .collect(),
            Err(arc) => arc
                .iter()
                .cloned()
                .zip(self.values.into_iter().map(|v| v.to_json_value()))
                .collect(),
        }
    }

    #[inline]
    pub fn iter(&self) -> impl Iterator<Item = (&str, &CompactValue)> {
        self.field_names
            .iter()
            .map(|f| f.as_str())
            .zip(self.values.iter())
    }

    pub fn into_field_iter(self) -> impl Iterator<Item = (String, CompactValue)> {
        match Arc::try_unwrap(self.field_names) {
            Ok(names) => names
                .into_iter()
                .zip(self.values)
                .collect::<Vec<_>>()
                .into_iter(),
            Err(arc) => arc
                .iter()
                .cloned()
                .zip(self.values)
                .collect::<Vec<_>>()
                .into_iter(),
        }
    }

    pub fn from_hashmap(key: i64, map: HashMap<String, Value>, field_names: &[String]) -> Self {
        let values = field_names
            .iter()
            .map(|f| {
                map.get(f.as_str())
                    .cloned()
                    .map(CompactValue::from_json_value)
                    .unwrap_or(CompactValue::Null)
            })
            .collect();
        Row {
            key,
            field_names: Arc::new(field_names.to_vec()),
            values,
            system_values: HashMap::new(),
        }
    }

    #[inline]
    pub fn with_shared_fields(
        key: i64,
        field_names: Arc<Vec<String>>,
        values: SmallVec<[CompactValue; 8]>,
    ) -> Self {
        Row {
            key,
            field_names,
            values,
            system_values: HashMap::new(),
        }
    }
}

#[cfg(test)]
#[path = "value_impl_tests.rs"]
mod tests;
