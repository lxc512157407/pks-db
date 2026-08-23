//! Saga 线上类型（Plan34 S3-b 预清：自 src/storage/saga/types.rs 下沉）
//!
//! 纯 serde 数据契约；原位 src/storage/saga/types.rs 改 re-export shim，
//! 全库 `crate::storage::saga::SagaStep` 等引用零改动
//! （protocol/request.rs transact 面是主要消费者）。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// Saga 步骤定义
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SagaStep {
    /// 步骤名称（用于关联补偿操作）
    pub name: String,
    /// DSQP 操作类型
    pub operation: String,
    /// 目标表
    pub table: String,
    /// 过滤条件（用于 update/delete）
    #[serde(default)]
    pub filters: HashMap<String, Value>,
    /// 操作数据（用于 insert/update）
    #[serde(default)]
    pub data: HashMap<String, Value>,
    /// 向量数据（可选）
    #[serde(default)]
    pub vector: Option<Vec<f32>>,
    /// 文本数据（可选）
    #[serde(default)]
    pub query_text: Option<String>,
}

/// Saga 执行结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SagaResult {
    /// 总步骤数
    pub total_steps: usize,
    /// 成功步骤数
    pub completed_steps: usize,
    /// 失败步骤名称
    pub failed_step: Option<String>,
    /// 失败原因
    pub error: Option<String>,
    /// 是否执行了补偿
    pub compensated: bool,
    /// 每步的结果摘要
    pub step_results: Vec<SagaStepResult>,
}

/// 单步执行结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SagaStepResult {
    pub name: String,
    pub success: bool,
    pub rows_affected: u64,
    pub error: Option<String>,
}
