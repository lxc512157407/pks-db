/// 关联定义与访问级别、命名空间模式
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationDef {
    pub target_table: String,
    pub key: String,
    pub target_key: String,
    pub access: AccessLevel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AccessLevel {
    Auto,
    Explicit,
    Private,
}

/// 控制表数据的内部管理方式。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum NamespaceMode {
    /// Region 分区 + 封存时优化（Zone Map, Field Index, Dead Map）。
    /// 适用于 AI Agent 查询模式（点过滤、多条件）。
    #[default]
    Region,
    /// 普通 emdb Bitcask + SkipMap。适用于范围扫描密集的表（事件日志、时序）。
    Legacy,
}
