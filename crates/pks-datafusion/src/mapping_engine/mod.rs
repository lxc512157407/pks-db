//! 字段映射引擎——源数据 schema 推断 → 自动匹配 → 风险检测 → PKS EntityDef。
//!
//! 核心能力：
//! - `SchemaInference`：从 DataFusion 推断结果（Arrow Schema）提取源字段信息。
//! - `FieldMapping` + `TransformRule`：描述源字段 → 目标字段的转换规则。
//! - `RiskLevel` + `MappingRisk`：识别有数据丢失风险的映射。
//! - `MappingEngine`：给定源 Schema + 目标 EntityDef，自动推断 FieldMapping 列表 + 风险报告。
//!
//! 使用方式：
//! ```text
//! let engine = MappingEngine::new();
//! let result = engine.infer(&source_schema, &target_entity);
//! for m in result.mappings { ... }
//! for r in result.risks { ... }
//! ```

use crate::datafusion::arrow_conv::field_type_to_arrow;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::error::PksResult;
use datafusion::arrow::array::{Array, LargeStringArray, StringArray};
#[cfg(test)] // Int64Array 仅测试模块使用（3df4548c〔sha 验伪 2026-09-18〕 误删补回，改为 test 门控）
use datafusion::arrow::array::Int64Array;
use datafusion::arrow::datatypes::{DataType, SchemaRef, TimeUnit};
use datafusion::arrow::record_batch::RecordBatch;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

// ===== 转换规则 =====

// ===== 模块拆分（2026-09-26，自原 2190 行单文件按层拆出）=====
// 映射类型定义：TransformRule/RiskLevel/FieldMapping/MappingResult/SourceFieldInfo
mod types;
// 映射引擎主体
mod engine;
// Arrow 类型名工具 + 数组值转换族
mod transform;
// 模板存储（__mapping_templates 表 CRUD）
mod template;

pub use engine::*;
pub use template::*;
pub use transform::*;
pub use types::*;

#[cfg(test)]
mod tests;
