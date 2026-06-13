/// 序列化共享类型定义
///
/// BincodeRow 等跨子模块共用的数据结构。
use crate::storage::pks_backend::{CompactValue, Row, SmallStr};
use serde_json::Value;
use smallvec::SmallVec;
use std::sync::Arc;

/// Bincode 行结构
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct BincodeRow {
    pub(crate) key: i64,
    pub(crate) values: Vec<(String, Value)>,
}

/// BincodeRow 转为 Row（使用共享字段名）
pub(crate) fn bincode_row_to_row_shared(bc: BincodeRow, shared_fn: &Arc<Vec<String>>) -> Row {
    let values: SmallVec<[CompactValue; 8]> = bc
        .values
        .into_iter()
        .map(|(_, v)| CompactValue::from_json_value(v))
        .collect();
    Row::with_shared_fields(bc.key, shared_fn.clone(), values)
}
