/// Bitcask 后端插入操作模块
use pks_common::entity::FieldType;

// 供子模块测试 `use super::*` glob 取用（mod.rs 自身不直接使用）：
#[allow(unused_imports)]
use pks_common::error::PksResult;
#[allow(unused_imports)]
use pks_common::value::{CompactValue, Row};
#[allow(unused_imports)]
use smallvec::SmallVec;
#[allow(unused_imports)]
use std::sync::Arc;
#[allow(unused_imports)]
use crate::bitcask_backend::open::BitcaskBackend;

/// 根据 schema 字段定义估算单条记录的序列化字节数
///
/// 有 schema：按字段类型精确计算，建表后固定不变
/// 无 schema：返回 0（由调用方序列化第一条数据兜底）
fn estimate_record_size_from_schema(
    table: &str,
    entity_graph: &dashmap::DashMap<String, pks_common::entity::EntityDef>,
) -> usize {
    let entity = match pks_common::entity::registry::get_entity(entity_graph, table) {
        Some(e) => e,
        None => return 0,
    };
    if entity.fields.is_empty() {
        return 0;
    }

    let mut size = 9usize; // format byte(1) + key(8)

    // V2 bitmap 格式：bitmap(8) + 各非 null 字段值
    size += 8; // bitmap
    for field in &entity.fields {
        size += field_type_value_size(&field.field_type);
    }

    size
}

/// 估算单个字段值的序列化字节数（V2 紧凑格式）
fn field_type_value_size(ft: &FieldType) -> usize {
    match ft {
        FieldType::I64
        | FieldType::F64
        | FieldType::Timestamp
        | FieldType::TimestampTz
        | FieldType::Time
        | FieldType::Date
        | FieldType::Serial => 1 + 8,
        FieldType::Bool => 1 + 1,
        FieldType::Uuid => 1 + 16,
        FieldType::Decimal { .. } => 1 + 16, // tag + i128
        // 变长类型：tag + u32 len + 平均数据
        FieldType::String => 1 + 4 + 24, // 平均 24B（name/email/phone 等）
        FieldType::Bytes => 1 + 4 + 32,
        FieldType::Json => 1 + 4 + 64,
        FieldType::Enum { values, .. } => {
            let avg = values.iter().map(|v| v.len()).next().unwrap_or(8);
            1 + 4 + avg
        }
        FieldType::Array {
            element_type,
            length,
        } => {
            let elem = field_type_value_size(element_type);
            let count = length.unwrap_or(8);
            1 + 4 + elem * count
        }
        FieldType::Struct { fields } => {
            let inner: usize = fields
                .iter()
                .map(|f| field_type_value_size(&f.field_type))
                .sum();
            1 + inner
        }
        // batch-3：向量 = tag + u32 len + dim×4B（f32 平铺）
        FieldType::Vector { dim } => 1 + 4 + *dim as usize * 4,
        // Interval（plan54 D11①）：预估上界 = tag + Arrow MonthDayNano
        // 三元组 16B（months i32 + days i32 + nanos i64）——热区仅预估尺寸
        // 用于容量规划，非精确承诺
        FieldType::Interval { .. } => 1 + 16,
    }
}

mod insert_rows;
mod replace_rows;

#[cfg(test)]
mod insert_deep_tests;

