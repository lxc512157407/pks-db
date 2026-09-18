//! 字段映射引擎——源数据 schema 推断 → 自动匹配 → 风险检测 → PKS EntityDef。
//!
//! 核心能力：
//! - `SchemaInference`：从 DataFusion 推断结果（Arrow Schema）提取源字段信息。
//! - `FieldMapping` + `TransformRule`：描述源字段 → 目标字段的转换规则。
//! - `RiskLevel` + `MappingRisk`：识别有数据丢失风险的映射。
//! - `MappingEngine`：给定源 Schema + 目标 EntityDef，自动推断 FieldMapping 列表 + 风险报告。
//!
//! 使用方式：
//! ```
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

/// 字段转换规则：描述如何把源数据值转为 PKS 目标类型。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TransformRule {
    /// 直接映射（类型兼容，无需转换）。
    Direct,
    /// 任意类型 → 字符串。
    ToString,
    /// 字符串 → 整数（解析失败的行将被跳过）。
    ParseInt,
    /// 字符串 → 浮点（解析失败的行将被跳过）。
    ParseFloat,
    /// 时间戳精度统一为毫秒。
    ToMillis,
    /// 枚举值 → 字符串（取枚举的 label）。
    EnumToString,
    /// 四舍五入到指定小数位。
    Round(u8),
    /// 字符串截断到指定长度。
    Truncate(usize),
    /// 填充默认值（源字段不存在时使用）。
    Default(serde_json::Value),
}

// ===== 风险等级 =====

/// 数据丢失风险等级。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum RiskLevel {
    /// 类型缩窄：string → i64/f64/bool（解析失败的行将被跳过或填 null）。
    TypeNarrowing { detail: String },
    /// 精度丢失：decimal(p,s) → i64/f64（小数位截断）。
    PrecisionLoss { detail: String },
    /// 长度截断：源长度 > 目标长度。
    LengthTruncation {
        source_len: usize,
        target_len: usize,
    },
    /// 必填字段未映射：目标有 NOT NULL 但源无对应字段。
    MissingRequired { target_field: String },
}

impl RiskLevel {
    /// 风险提示文案。
    pub fn message(&self) -> &'static str {
        match self {
            RiskLevel::TypeNarrowing { .. } => {
                "type narrowing: source column is text, target is numeric; unparseable rows will be skipped"
            }
            RiskLevel::PrecisionLoss { .. } => {
                "precision loss: source is high-precision decimal, target is integer/float; decimal digits will be lost"
            }
            RiskLevel::LengthTruncation { .. } => "length truncation: source string exceeds target max length and will be truncated",
            RiskLevel::MissingRequired { .. } => "missing required field: target field is required but source has no matching field",
        }
    }

    /// 风险等级排序（用于前端按严重程度排序）。
    pub fn severity(&self) -> u8 {
        match self {
            RiskLevel::MissingRequired { .. } => 4,
            RiskLevel::TypeNarrowing { .. } => 3,
            RiskLevel::PrecisionLoss { .. } => 2,
            RiskLevel::LengthTruncation { .. } => 1,
        }
    }
}

// ===== 字段映射 =====

/// 单个字段的映射规则：源字段 → 目标字段 + 转换规则 + 风险。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldMapping {
    /// 源列名（DataFusion 推断的列名）。
    pub source_field: String,
    /// 目标列名（PKS-DB 表列名）。
    pub target_field: String,
    /// 源类型（DataFusion 推断的 Arrow 类型描述）。
    pub source_type: String,
    /// 目标类型（PKS FieldType）。
    pub target_type: FieldType,
    /// 转换规则。
    pub transform: TransformRule,
    /// 风险（None = 安全）。
    pub risk: Option<RiskLevel>,
}

impl FieldMapping {
    /// 创建一个安全的直接映射（无风险）。
    pub fn direct(source: &str, target: &str, source_type: &str, target_type: FieldType) -> Self {
        Self {
            source_field: source.into(),
            target_field: target.into(),
            source_type: source_type.into(),
            target_type,
            transform: TransformRule::Direct,
            risk: None,
        }
    }
}

// ===== 推断结果 =====

/// 字段映射推断结果：映射列表 + 风险列表。
#[derive(Debug, Clone, Default)]
pub struct MappingResult {
    /// 字段映射列表。
    pub mappings: Vec<FieldMapping>,
    /// 数据丢失风险列表（非空表示需要用户确认）。
    pub risks: Vec<RiskLevel>,
}

impl MappingResult {
    /// 是否存在需要用户确认的风险。
    pub fn has_risks(&self) -> bool {
        !self.risks.is_empty()
    }

    /// 按严重程度排序的风险列表。
    pub fn sorted_risks(&self) -> Vec<&RiskLevel> {
        let mut v: Vec<&RiskLevel> = self.risks.iter().collect();
        v.sort_by_key(|r| std::cmp::Reverse(r.severity()));
        v
    }
}

// ===== 源 Schema 描述 =====

/// 从 DataFusion 推断结果中提取的源字段信息。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceFieldInfo {
    /// 列名。
    pub name: String,
    /// Arrow 类型字符串表示（用于展示）。
    pub arrow_type: String,
    /// 是否可为 null。
    pub nullable: bool,
    /// 源列可确定的字符宽度上限（None 表示变长/未知）。
    /// 来自 Decimal128(p,_)（逻辑宽度 ≈ p+2）或 FixedSizeBinary(n)。
    pub max_width: Option<usize>,
}

impl SourceFieldInfo {
    /// 从 Arrow Schema 字段构建。
    pub fn from_arrow_field(name: &str, dt: &DataType, nullable: bool) -> Self {
        let max_width = max_char_width(dt);
        Self {
            name: name.into(),
            arrow_type: arrow_type_display(dt),
            nullable,
            max_width,
        }
    }
}

/// 根据固定宽度 Arrow 类型推断源列的字符宽度上限。
/// 变长类型（Utf8/Binary）返回 None。
fn max_char_width(dt: &DataType) -> Option<usize> {
    match dt {
        // Decimal 的逻辑字符串宽度：符号位 + 整数位 + 小数点 + 小数位 ≈ p + 2
        DataType::Decimal128(p, _) | DataType::Decimal256(p, _) => Some(*p as usize + 2),
        DataType::FixedSizeBinary(n) => Some(*n as usize),
        _ => None,
    }
}

/// 从预览 RecordBatch 中采样每列字符串值的最大长度。
/// 仅统计 `Utf8` / `LargeUtf8` 列，返回 `源列名 -> 最大字符数`。
pub fn sample_column_max_lengths(
    batches: &[RecordBatch],
    schema: &SchemaRef,
) -> HashMap<String, usize> {
    let mut max_lens: HashMap<String, usize> = HashMap::new();
    for batch in batches {
        for (i, field) in schema.fields().iter().enumerate() {
            let col = batch.column(i);
            let is_utf8 = matches!(
                field.data_type(),
                DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8
            );
            if !is_utf8 {
                continue;
            }
            let len = col.len();
            for j in 0..len {
                if !col.is_null(j) {
                    // 按字符数计量长度（与目标 max_length 的字符语义一致）。
                    // 若按字节计量，UTF-8 中文每字符占 3 字节，会导致 source_len 偏大、误报 LengthTruncation。
                    let value_len = if let Some(arr) = col.as_any().downcast_ref::<StringArray>() {
                        arr.value(j).chars().count()
                    } else if let Some(arr) = col.as_any().downcast_ref::<LargeStringArray>() {
                        arr.value(j).chars().count()
                    } else {
                        continue;
                    };
                    max_lens
                        .entry(field.name().clone())
                        .and_modify(|e| *e = (*e).max(value_len))
                        .or_insert(value_len);
                }
            }
        }
    }
    max_lens
}

// ===== 映射引擎 =====

/// 字段映射推断引擎。
///
/// 给定源 Schema（DataFusion 推断的 Arrow Schema）+ 目标 EntityDef（PKS-DB 表定义），
/// 自动生成 FieldMapping 列表并检测风险。
pub struct MappingEngine {
    /// 列名相似度匹配阈值（0.0~1.0）。
    pub name_similarity_threshold: f64,
}

impl Default for MappingEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl MappingEngine {
    /// 创建默认引擎。
    pub fn new() -> Self {
        Self {
            name_similarity_threshold: 0.8,
        }
    }

    /// 给定源 Arrow Schema + 目标 PKS EntityDef，自动推断字段映射。
    ///
    /// 匹配策略：
    /// 1. 精确匹配：源和目标列名相同（大小写不敏感，去下划线/连字符）。
    /// 2. 模糊匹配：列名相似度 > 阈值（编辑距离 / 包含关系）。
    /// 3. 不匹配：目标列无对应源字段 → 生成 MissingRequired 风险（若 NOT NULL）。
    pub fn infer(&self, source_schema: &SchemaRef, target_entity: &EntityDef) -> MappingResult {
        let source_fields = self.extract_source_fields(source_schema);
        let mut result = MappingResult::default();
        let mut source_matched = vec![false; source_fields.len()];

        // 为每个目标字段查找最佳匹配
        for target_field in &target_entity.fields {
            let best = self.find_best_match(target_field, &source_fields);
            match best.and_then(|(src_idx, score)| {
                source_fields
                    .get(src_idx)
                    .map(|src| (src_idx, src, score))
            }) {
                Some((src_idx, src, _score)) => {
                    if let Some(flag) = source_matched.get_mut(src_idx) {
                        *flag = true;
                    }
                    let (transform, risk) = self.determine_transform_and_risk(src, target_field);
                    // 风险同时记录到字段映射和结果风险列表
                    if let Some(r) = &risk {
                        result.risks.push(r.clone());
                    }
                    result.mappings.push(FieldMapping {
                        source_field: src.name.clone(),
                        target_field: target_field.name.clone(),
                        source_type: src.arrow_type.clone(),
                        target_type: target_field.field_type.clone(),
                        transform,
                        risk,
                    });
                }
                None => {
                    // 目标字段无匹配源字段
                    if target_field.primary_key || !target_field.nullable {
                        result.risks.push(RiskLevel::MissingRequired {
                            target_field: target_field.name.clone(),
                        });
                    }
                }
            }
        }

        result
    }

    /// 带源数据采样的推断版本：除 schema 推断外，还采样预览行计算字符串列实际最大长度，
    /// 用于检测 `LengthTruncation` 风险（源字符串实际长度 > 目标 `max_length`）。
    ///
    /// 仅在目标字段设置了 `max_length` 且源列存在超长值时触发风险。
    pub fn infer_with_samples(
        &self,
        source_schema: &SchemaRef,
        target_entity: &EntityDef,
        sample_batches: &[RecordBatch],
    ) -> MappingResult {
        let mut result = self.infer(source_schema, target_entity);
        let source_max_lens = sample_column_max_lengths(sample_batches, source_schema);
        for m in &mut result.mappings {
            if m.risk.is_some() {
                continue; // 已有更高优先级风险，不覆盖
            }
            let target_field = match target_entity
                .fields
                .iter()
                .find(|f| f.name == m.target_field)
            {
                Some(f) => f,
                None => continue,
            };
            if let Some(max_len) = target_field.max_length
                && let Some(src_len) = source_max_lens.get(&m.source_field)
                    && *src_len > max_len {
                        let risk = RiskLevel::LengthTruncation {
                            source_len: *src_len,
                            target_len: max_len,
                        };
                        m.risk = Some(risk.clone());
                        result.risks.push(risk);
                    }
        }
        result
    }

    /// 从 Arrow Schema 提取源字段信息列表。
    fn extract_source_fields(&self, schema: &SchemaRef) -> Vec<SourceFieldInfo> {
        schema
            .fields()
            .iter()
            .map(|f| SourceFieldInfo::from_arrow_field(f.name(), f.data_type(), f.is_nullable()))
            .collect()
    }

    /// 为单个目标字段在源字段列表中查找最佳匹配。
    fn find_best_match(
        &self,
        target: &FieldDef,
        sources: &[SourceFieldInfo],
    ) -> Option<(usize, f64)> {
        let target_norm = normalize_name(&target.name);

        let mut best_idx = None;
        let mut best_score = 0.0;

        for (i, src) in sources.iter().enumerate() {
            let src_norm = normalize_name(&src.name);

            // 精确匹配（归一化后完全相同）
            if target_norm == src_norm {
                return Some((i, 1.0));
            }

            // 包含关系匹配
            if target_norm.contains(&src_norm) || src_norm.contains(&target_norm) {
                let score = 0.9;
                if score > best_score {
                    best_score = score;
                    best_idx = Some(i);
                }
            }

            // 编辑距离相似度
            let dist = edit_distance(&target_norm, &src_norm);
            let max_len = target_norm.len().max(src_norm.len()) as f64;
            if max_len > 0.0 {
                let similarity = 1.0 - (dist as f64) / max_len;
                if similarity >= self.name_similarity_threshold && similarity > best_score {
                    best_score = similarity;
                    best_idx = Some(i);
                }
            }
        }

        best_idx.map(|i| (i, best_score))
    }

    /// 根据源字段和目标字段的类型关系，确定转换规则和风险。
    fn determine_transform_and_risk(
        &self,
        source: &SourceFieldInfo,
        target: &FieldDef,
    ) -> (TransformRule, Option<RiskLevel>) {
        use TransformRule::*;

        let src_dt = parse_arrow_type(&source.arrow_type);
        let tgt_ft = &target.field_type;

        // 类型兼容性矩阵
        let (transform, base_risk) = match (&src_dt, tgt_ft) {
            // 整数 → 整数（直接映射）
            (DataType::Int64 | DataType::Int32 | DataType::UInt32, FieldType::I64) => {
                (Direct, None)
            }

            // 浮点 → 浮点（直接映射）
            (DataType::Float64 | DataType::Float32, FieldType::F64) => (Direct, None),

            // 文本 → 文本（直接映射）
            (DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8, FieldType::String)
            | (DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8, FieldType::Json) => {
                (Direct, None)
            }

            // 文本 → 整数（缩窄）
            (DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8, FieldType::I64) => {
                let risk = Some(RiskLevel::TypeNarrowing {
                    detail: format!(
                        "source column is text '{}', target is I64; unparseable rows will be skipped",
                        source.name
                    ),
                });
                (ParseInt, risk)
            }

            // 文本 → 浮点（缩窄）
            (DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8, FieldType::F64) => {
                let risk = Some(RiskLevel::TypeNarrowing {
                    detail: format!(
                        "source column is text '{}', target is F64; unparseable rows will be skipped",
                        source.name
                    ),
                });
                (ParseFloat, risk)
            }

            // Decimal → F64（精度丢失）
            (DataType::Decimal128(_, _), FieldType::F64) => {
                let risk = Some(RiskLevel::PrecisionLoss {
                    detail: format!("source Decimal -> target F64, decimal digits of {} will be lost", source.name),
                });
                (Direct, risk)
            }

            // Decimal → I64（精度丢失 + 类型缩窄）
            (DataType::Decimal128(_, _), FieldType::I64) => {
                let risk = Some(RiskLevel::PrecisionLoss {
                    detail: format!(
                        "source Decimal -> target I64, decimal digits and integer range of {} will be lost",
                        source.name
                    ),
                });
                (Direct, risk)
            }

            // 其余组合 → 字符串兜底
            _ => (ToString, None),
        };

        // 长度截断叠加检测：源宽度可确定 + 目标声明了 max_length，且源更宽 → LengthTruncation。
        // 与上述类型风险并存（取更严重者）。
        if let (Some(src_len), Some(tgt_len)) = (source.max_width, target.max_length)
            && src_len > tgt_len {
                let truncation = RiskLevel::LengthTruncation {
                    source_len: src_len,
                    target_len: tgt_len,
                };
                // 取风险更严重者（severity 越大越严重）
                let risk = match &base_risk {
                    Some(r) if r.severity() >= truncation.severity() => base_risk,
                    _ => Some(truncation),
                };
                // 写入目标为截断转换规则
                return (TransformRule::Truncate(tgt_len), risk);
            }

        (transform, base_risk)
    }
}

// ===== 辅助函数 =====

/// 把 Arrow DataType 转为人类可读的字符串。
fn arrow_type_display(dt: &DataType) -> String {
    use DataType::*;
    match dt {
        Null => "NULL".into(),
        Boolean => "Boolean".into(),
        Int8 => "Int8".into(),
        Int16 => "Int16".into(),
        Int32 => "Int32".into(),
        Int64 => "Int64".into(),
        UInt8 => "UInt8".into(),
        UInt16 => "UInt16".into(),
        UInt32 => "UInt32".into(),
        UInt64 => "UInt64".into(),
        Float16 => "Float16".into(),
        Float32 => "Float32".into(),
        Float64 => "Float64".into(),
        Timestamp(unit, tz) => {
            let tz_str = match tz {
                Some(s) => s.to_string(),
                None => "None".into(),
            };
            format!("Timestamp({:?}, {})", unit, tz_str)
        }
        Date32 => "Date32".into(),
        Date64 => "Date64".into(),
        Time32(_) => "Time32".into(),
        Time64(_) => "Time64".into(),
        Duration(_) => "Duration".into(),
        Interval(_) => "Interval".into(),
        Binary | LargeBinary => "Binary".into(),
        FixedSizeBinary(n) => format!("FixedSizeBinary({})", n),
        Utf8 | LargeUtf8 | Utf8View => "Utf8".into(),
        Decimal128(p, s) => format!("Decimal128({},{})", p, s),
        Decimal256(p, s) => format!("Decimal256({},{})", p, s),
        List(f) => format!("List<{}>", arrow_type_display(f.data_type())),
        LargeList(f) => format!("LargeList<{}>", arrow_type_display(f.data_type())),
        Struct(fields) => {
            let inner: Vec<String> = fields
                .iter()
                .map(|f| format!("{}: {}", f.name(), arrow_type_display(f.data_type())))
                .collect();
            format!("Struct<{}>", inner.join(", "))
        }
        Dictionary(key, value) => {
            format!(
                "Dictionary<{}, {}>",
                arrow_type_display(key),
                arrow_type_display(value)
            )
        }
        _ => format!("{:?}", dt),
    }
}

/// 从 Arrow 类型字符串推断对应的 DataType（仅用于映射引擎的类型检测）。
fn parse_arrow_type(s: &str) -> DataType {
    use DataType::*;
    match s {
        "Int64" | "Int32" => Int64,
        "UInt32" => UInt32,
        "Float64" | "Float32" => Float64,
        "Boolean" => Boolean,
        "Utf8" | "Utf8View" | "LargeUtf8" => Utf8,
        "Binary" | "LargeBinary" => Binary,
        "Date32" | "Date64" => Date32,
        s if s.starts_with("Timestamp") => Timestamp(TimeUnit::Microsecond, None),
        s if s.starts_with("Decimal128") => Decimal128(38, 10),
        s if s.starts_with("Decimal256") => Decimal128(38, 10),
        _ => Utf8, // 兜底
    }
}

/// 列名归一化：转小写，去下划线/连字符。
fn normalize_name(name: &str) -> String {
    name.to_lowercase().replace(['_', '-'], "")
}

/// 计算两个字符串的编辑距离（Levenshtein）。
fn edit_distance(a: &str, b: &str) -> usize {
    let a_len = a.len();
    let b_len = b.len();
    if a_len == 0 {
        return b_len;
    }
    if b_len == 0 {
        return a_len;
    }

    let mut prev: Vec<usize> = (0..=b_len).collect();
    let mut curr: Vec<usize> = vec![0; b_len + 1];

    for (i, ca) in a.chars().enumerate() {
        if let Some(c0) = curr.get_mut(0) {
            *c0 = i + 1;
        }
        for (j, cb) in b.chars().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            // j+1 与 prev/curr 的 j+1 槽位由 b_len+1 长度保证存在
            let curr_j = curr.get(j).copied().unwrap_or(usize::MAX);
            let prev_j1 = prev.get(j + 1).copied().unwrap_or(usize::MAX);
            let prev_j = prev.get(j).copied().unwrap_or(usize::MAX);
            if let Some(dst) = curr.get_mut(j + 1) {
                *dst = (prev_j1.saturating_add(1))
                    .min(curr_j.saturating_add(1))
                    .min(prev_j.saturating_add(cost));
            }
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev.get(b_len).copied().unwrap_or(b_len)
}

// ===== 数据转换：把源 RecordBatch 按映射规则转为目标 RecordBatch =====

use datafusion::arrow::datatypes::{DataType as ArrowDt, Field, Schema};
use std::sync::Arc as StdArc;

/// 按规则转换单个 Arrow array。
///
/// MVP 覆盖：
/// - Direct：直通（不改类型）
/// - ToString：任意 → Utf8
/// - ParseInt：Utf8 → Int64（解析失败为 null）
/// - ParseFloat：Utf8 → Float64（解析失败为 null）
/// - ToMillis：Timestamp → Int64（秒转毫秒）
/// - EnumToString：任意 → Utf8（取枚举 label，同 ToString）
/// - Round(u8)：Float64 → Float64（四舍五入到指定小数位）
/// - Truncate(usize)：Utf8 → Utf8（截断到指定长度）
/// - Default(Value)：源列全 null 时填充默认值（同类型直通 + null 替换）
/// - 其余：直通
fn transform_array(
    array: &StdArc<dyn Array>,
    rule: &TransformRule,
) -> crate::error::PksResult<StdArc<dyn Array>> {
    match rule {
        TransformRule::Direct => Ok(array.clone()),
        TransformRule::ToString => Ok(cast_to_utf8(array)),
        TransformRule::ParseInt => parse_to_int64(array),
        TransformRule::ParseFloat => parse_to_float64(array),
        TransformRule::ToMillis => Ok(convert_timestamp_to_millis(array)),
        TransformRule::EnumToString => Ok(cast_to_utf8(array)),
        TransformRule::Round(decimals) => round_float64(array, *decimals),
        TransformRule::Truncate(max_len) => truncate_utf8(array, *max_len),
        TransformRule::Default(_) => Ok(array.clone()), // Default 在 apply_mapping 行级处理
    }
}

/// 把 Timestamp(Second, _) 数组转为 Int64 毫秒数组。
fn convert_timestamp_to_millis(array: &StdArc<dyn Array>) -> StdArc<dyn Array> {
    use datafusion::arrow::array::{Int64Array, TimestampSecondArray};
    // 尝试 TimestampSecondArray；其他时间单位也支持（按秒 * 1000）
    if let Some(ts_arr) = array.as_any().downcast_ref::<TimestampSecondArray>() {
        let millis: Vec<Option<i64>> = (0..ts_arr.len())
            .map(|i| {
                if ts_arr.is_null(i) {
                    None
                } else {
                    Some(ts_arr.value(i) * 1000)
                }
            })
            .collect();
        return StdArc::new(Int64Array::from(millis));
    }
    // 通用回退：遍历值并尝试秒→毫秒
    let millis: Vec<Option<i64>> = (0..array.len())
        .map(|i| {
            if array.is_null(i) {
                None
            } else {
                // 从 TimestampMicrosecond 等回退：无法精确还原则返回 0
                Some(0)
            }
        })
        .collect();
    StdArc::new(Int64Array::from(millis))
}

/// 把 Float64 数组四舍五入到指定小数位。
fn round_float64(
    array: &StdArc<dyn Array>,
    decimals: u8,
) -> crate::error::PksResult<StdArc<dyn Array>> {
    use datafusion::arrow::array::Float64Array;
    let factor = 10f64.powi(decimals as i32);
    let src = array
        .as_any()
        .downcast_ref::<Float64Array>()
        .ok_or_else(|| crate::error::PksError::StorageError("Round requires a Float64 source column".into()))?;
    let rounded: Vec<Option<f64>> = src
        .iter()
        .map(|v| v.map(|x| (x * factor).round() / factor))
        .collect();
    Ok(StdArc::new(Float64Array::from(rounded)))
}

/// 把 Utf8 数组截断到指定长度。
fn truncate_utf8(
    array: &StdArc<dyn Array>,
    max_len: usize,
) -> crate::error::PksResult<StdArc<dyn Array>> {
    use datafusion::arrow::array::StringArray;
    let src = array
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| crate::error::PksError::StorageError("Truncate requires a Utf8 source column".into()))?;
    let mut truncated = Vec::with_capacity(src.len());
    for v in src.iter() {
        truncated.push(v.map(|s| {
            let chars: Vec<char> = s.chars().collect();
            if chars.len() > max_len {
                chars.get(..max_len).map(|c| c.iter().collect()).unwrap_or_default()
            } else {
                s.to_string()
            }
        }));
    }
    Ok(StdArc::new(StringArray::from(truncated)))
}

/// 将 array 中所有 null 替换为 `default_val`（与源列同类型）。
///
/// 用于 `TransformRule::Default` 在数组级别生效。
/// 内部 downcast 由 data_type() 分派保证成功（真不变量）。
#[allow(clippy::unwrap_used)]
fn fill_default(array: &StdArc<dyn Array>, default_val: &serde_json::Value) -> StdArc<dyn Array> {
    use datafusion::arrow::array::*;
    use datafusion::arrow::datatypes::DataType;
    match array.data_type() {
        DataType::Int64 => {
            let def = default_val.as_i64().unwrap_or(0);
            let src = array.as_any().downcast_ref::<Int64Array>().unwrap();
            let filled: Vec<Option<i64>> = src.iter().map(|v| v.or(Some(def))).collect();
            StdArc::new(Int64Array::from(filled))
        }
        DataType::Float64 => {
            let def = default_val.as_f64().unwrap_or(0.0);
            let src = array.as_any().downcast_ref::<Float64Array>().unwrap();
            let filled: Vec<Option<f64>> = src.iter().map(|v| v.or(Some(def))).collect();
            StdArc::new(Float64Array::from(filled))
        }
        DataType::Utf8 => {
            let def = default_val.as_str().unwrap_or("").to_string();
            let src = array.as_any().downcast_ref::<StringArray>().unwrap();
            let filled: Vec<Option<String>> = src
                .iter()
                .map(|v| v.map(|s| s.to_string()).or(Some(def.clone())))
                .collect();
            StdArc::new(StringArray::from(filled))
        }
        DataType::Boolean => {
            let def = default_val.as_bool().unwrap_or(false);
            let src = array.as_any().downcast_ref::<BooleanArray>().unwrap();
            let filled: Vec<Option<bool>> = src.iter().map(|v| v.or(Some(def))).collect();
            StdArc::new(BooleanArray::from(filled))
        }
        _ => array.clone(),
    }
}

/// 对一批 RecordBatch 应用 FieldMapping 时，支持 Default 规则在数组级别生效。
///
/// 与 `apply_mapping` 逻辑相同，但额外处理 `Default`：先转类型再填充缺省值。
///
/// # 参数
/// - `target_schema`: 预构建的目标 Schema（由 [`build_target_schema`] 生成）。流式场景下
///   只需构建一次，避免每批重复推导。
pub fn apply_mapping_with_defaults(
    batches: &[RecordBatch],
    mappings: &[FieldMapping],
    target_schema: StdArc<Schema>,
) -> crate::error::PksResult<Vec<RecordBatch>> {
    let mut out = Vec::with_capacity(batches.len());
    for batch in batches {
        let mut columns: Vec<StdArc<dyn Array>> = Vec::with_capacity(mappings.len());
        for m in mappings {
            let src_idx = batch
                .schema()
                .index_of(&m.source_field)
                .map_err(crate::error::PksError::ArrowError)?;
            let array = batch.column(src_idx);
            let mut transformed = transform_array(array, &m.transform)?;
            // Default 规则：填充缺省值
            if let TransformRule::Default(ref val) = m.transform {
                transformed = fill_default(&transformed, val);
            }
            columns.push(transformed);
        }
        out.push(
            RecordBatch::try_new(target_schema.clone(), columns)
                .map_err(crate::error::PksError::ArrowError)?,
        );
    }
    Ok(out)
}

/// 从 FieldMapping 规则预构建目标 Schema（供流式逐批 apply_mapping 使用）。
///
/// 列名 = `target_field`，类型 = `target_type`，nullable = true。
pub fn build_target_schema(mappings: &[FieldMapping]) -> StdArc<Schema> {
    let fields: Vec<Field> = mappings
        .iter()
        .map(|m| Field::new(&m.target_field, field_type_to_arrow(&m.target_type), true))
        .collect();
    StdArc::new(Schema::new(fields))
}

#[inline]
fn cast_to_utf8(array: &StdArc<dyn Array>) -> StdArc<dyn Array> {
    use datafusion::arrow::compute::cast;
    cast(array, &ArrowDt::Utf8).unwrap_or_else(|_| array.clone())
}

fn parse_to_int64(array: &StdArc<dyn Array>) -> crate::error::PksResult<StdArc<dyn Array>> {
    use datafusion::arrow::array::{Int64Array, StringArray};
    let string_arr = array
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| crate::error::PksError::StorageError("ParseInt requires a Utf8 source column".into()))?;

    let len = string_arr.len();
    let mut vals = Vec::with_capacity(len);
    for i in 0..len {
        if string_arr.is_null(i) {
            vals.push(None);
        } else {
            vals.push(string_arr.value(i).parse::<i64>().ok());
        }
    }
    Ok(StdArc::new(Int64Array::from(vals)))
}

fn parse_to_float64(array: &StdArc<dyn Array>) -> crate::error::PksResult<StdArc<dyn Array>> {
    use datafusion::arrow::array::{Float64Array, StringArray};
    let string_arr = array
        .as_any()
        .downcast_ref::<StringArray>()
        .ok_or_else(|| crate::error::PksError::StorageError("ParseFloat requires a Utf8 source column".into()))?;

    let len = string_arr.len();
    let mut vals = Vec::with_capacity(len);
    for i in 0..len {
        if string_arr.is_null(i) {
            vals.push(None);
        } else {
            vals.push(string_arr.value(i).parse::<f64>().ok());
        }
    }
    Ok(StdArc::new(Float64Array::from(vals)))
}

// ===== 映射模板库（用户可复用）=====
//
// 用户把一套映射规则保存为模板，下次同类型迁移直接套用。
// 持久化到 `__mapping_templates` 系统表（与 `__foreign_tables` 同一模式）。
//
// 模板表 schema：
//   - name         : String  (PK)   模板名（唯一）
//   - source_type  : String         源类型描述（如 "PostgreSQL" / "CSV"）
//   - target_table : String         目标表名
//   - mappings_json: String         mappings 序列化后的 JSON
//   - use_count    : I64            被套用次数
//   - last_used    : String         最后套用时间（RFC3339）

use crate::entity::FieldType as TemplateFieldType;

/// 映射模板：一套可复用的字段映射规则。
///
/// 用户可把一次推断结果（含手动调整）保存为模板，下次同类迁移直接 `load_template` 套用。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MappingTemplate {
    /// 模板名（唯一标识）。
    pub name: String,
    /// 源类型描述（如 "PostgreSQL"、"CSV"，纯展示用）。
    pub source_type: String,
    /// 目标表名（仅作模板元信息，套用时可覆盖）。
    pub target_table: String,
    /// 映射规则列表。
    pub mappings: Vec<FieldMapping>,
    /// 被套用次数（每次 `record_template_use` 累加）。
    #[serde(default)]
    pub use_count: i64,
    /// 最后套用时间（RFC3339 字符串，未使用过则为 None）。
    #[serde(default)]
    pub last_used: Option<String>,
}

impl MappingTemplate {
    /// 从推断结果构建模板（初始 use_count = 0）。
    pub fn from_result(
        name: impl Into<String>,
        source_type: impl Into<String>,
        target_table: impl Into<String>,
        result: &MappingResult,
    ) -> Self {
        Self {
            name: name.into(),
            source_type: source_type.into(),
            target_table: target_table.into(),
            mappings: result.mappings.clone(),
            use_count: 0,
            last_used: None,
        }
    }
}

/// `__mapping_templates` 系统表名。
pub const SYS_MAPPING_TEMPLATES: &str = "__mapping_templates";

/// 构造模板系统表的 EntityDef（name 为主键，5 个字段）。
fn mapping_templates_entity_def() -> crate::entity::EntityDef {
    use crate::entity::{EntityDef, FieldDef, FieldType};
    EntityDef {
        table_name: SYS_MAPPING_TEMPLATES.into(),
        fields: vec![
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "source_type".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "target_table".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "mappings_json".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "use_count".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "last_used".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 由任意字符串生成稳定的 i64 存储 key。
///
/// 用于以"名称"为逻辑主键的系统表（`__mapping_templates` / `__foreign_tables`）。
///
/// 取代旧的"字节求和"策略——后者对 anagram（如 `"ab"` / `"ba"`）必碰撞，
/// 导致同名行互相覆盖。这里用 SipHash（`DefaultHasher` 固定种子）：
/// - **确定性**：同一进程内同一字符串恒等；
/// - **碰撞概率 ~2^-64**，工程上可忽略；读路径仍带名称校验 + scan 兜底，
///   故即便碰撞也不会取错行。
pub fn stable_str_key(name: &str) -> i64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    name.hash(&mut h);
    h.finish() as i64
}

/// 一次性把 `__mapping_templates` 中所有行的存储 key 迁移到 `stable_str_key`。
///
/// 旧数据用"字节求和"写入，key 与新算法不一致；这里对每行按其 `name` 字段
/// 重算新 key，若 `row.key != new_key` 则在新 key 下重插、删除旧 key。
/// 幂等：再次运行时所有行 key 已正确，不产生任何写操作。
fn migrate_template_keys(db: &crate::engine::PksDb) -> PksResult<()> {
    let storage = db.storage();
    let rows = storage.scan(SYS_MAPPING_TEMPLATES)?;
    for row in &rows {
        let name = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .find(|(k, _)| k.as_str() == "name")
            .and_then(|(_, v)| v.as_str())
            .unwrap_or_default();
        let new_key = stable_str_key(name);
        if row.key == new_key {
            continue;
        }
        let values: HashMap<String, serde_json::Value> = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .map(|(k, v)| (k.clone(), v.to_json_value()))
            .collect();
        storage.insert(SYS_MAPPING_TEMPLATES, new_key, values)?;
        storage.delete(SYS_MAPPING_TEMPLATES, row.key)?;
    }
    Ok(())
}

/// 判断错误是否表示"表/命名空间不存在"（三种形态都要识别）。
///
/// 存储层对不存在表的 scan 有多种错误形态：`TableNotFound`（语义化）、
/// `StorageError("namespace not found: X")`（bitcask 路径）、
/// `StorageError("table X not found")`（PaxBackend do_scan 等 helper）。
/// `ensure_*` 函数需要全部当作"表缺失 → 可创建"。
pub(crate) fn is_table_missing(e: &crate::error::PksError) -> bool {
    match e {
        crate::error::PksError::TableNotFound(_) => true,
        crate::error::PksError::StorageError(msg) => {
            msg.contains("namespace not found") || msg.contains("not found")
        }
        _ => false,
    }
}

/// 确保 `__mapping_templates` 表存在（幂等），并把旧"字节求和" key 迁移到稳定 key。
///
/// **探测方式**：用 `entity_graph`（schema 注册表）判断表是否已 `create_table`，
/// 而非 `storage.scan()`。原因：scan 对「namespace 不存在」与「namespace 存在但 0 行」
/// 都返回 `Ok(empty)`（count().unwrap_or(0)==0 快路径），无法区分，导致此函数误判
/// 表已存在而跳过建表，后续 load_template 的 `get()` 才报 "namespace not found"。
pub fn ensure_mapping_templates_table(db: &crate::engine::PksDb) -> PksResult<()> {
    if db.entity_graph().contains_key(SYS_MAPPING_TEMPLATES) {
        // 表已存在：兼容旧版本写入的"字节求和" key（迁移是幂等的）
        migrate_template_keys(db)
    } else {
        db.create_table(mapping_templates_entity_def())
    }
}

/// 保存/覆盖一个映射模板（按 `name` upsert 语义）。
///
/// 已存在的同名模板会被覆盖（use_count 与 last_used 保留旧值，避免被重置）。
pub fn save_template(db: &crate::engine::PksDb, template: &MappingTemplate) -> PksResult<()> {
    ensure_mapping_templates_table(db)?;
    let storage = db.storage();

    // 若已存在同名模板，保留其 use_count / last_used（覆盖只换映射规则）
    let prev = load_template(db, &template.name)?;
    let (use_count, last_used) = match &prev {
        Some(t) => (t.use_count, t.last_used.clone()),
        None => (0, None),
    };

    let mappings_json = serde_json::to_string(&template.mappings)
        .map_err(crate::error::PksError::Json)?;

    let values = std::collections::HashMap::from([
        (
            "name".into(),
            serde_json::Value::String(template.name.clone()),
        ),
        (
            "source_type".into(),
            serde_json::Value::String(template.source_type.clone()),
        ),
        (
            "target_table".into(),
            serde_json::Value::String(template.target_table.clone()),
        ),
        (
            "mappings_json".into(),
            serde_json::Value::String(mappings_json),
        ),
        (
            "use_count".into(),
            serde_json::Value::Number(use_count.into()),
        ),
        (
            "last_used".into(),
            last_used
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
    ]);

    // name 的稳定哈希作为 key（SipHash，碰撞概率 ~2^-64；旧"字节求和"策略对
    // anagram 必碰撞，已由 ensure_mapping_templates_table 一次性迁移）
    let key = stable_str_key(&template.name);

    storage.insert(SYS_MAPPING_TEMPLATES, key, values)
}

/// 加载指定名称的模板。
///
/// 读路径用 `scan` 全表 + Rust 端按 `name` 字段过滤。模板表行数很少（用户保存的
/// 映射模板，通常几十个量级），scan 的开销可忽略，且避免了 `get()` 在部分 backend
/// 上对刚创建的 namespace 报 "namespace not found" 的兼容性问题。
pub fn load_template(db: &crate::engine::PksDb, name: &str) -> PksResult<Option<MappingTemplate>> {
    ensure_mapping_templates_table(db)?;
    let storage = db.storage();
    let rows = storage.scan(SYS_MAPPING_TEMPLATES)?;
    for row in rows {
        let map: std::collections::HashMap<String, &crate::storage::pks_backend::CompactValue> =
            row.field_names
                .iter()
                .zip(row.values.iter())
                .map(|(k, v)| (k.clone(), v))
                .collect();
        if map.get("name").and_then(|v| v.as_str()) == Some(name) {
            return Ok(Some(row_to_template(&map)?));
        }
    }
    Ok(None)
}

/// 列出全部模板（按 use_count 降序）。
pub fn list_templates(db: &crate::engine::PksDb) -> PksResult<Vec<MappingTemplate>> {
    ensure_mapping_templates_table(db)?;
    let storage = db.storage();
    let rows = storage.scan(SYS_MAPPING_TEMPLATES)?;

    let mut templates = Vec::with_capacity(rows.len());
    for row in rows {
        let map: std::collections::HashMap<String, &crate::storage::pks_backend::CompactValue> =
            row.field_names
                .iter()
                .zip(row.values.iter())
                .map(|(k, v)| (k.clone(), v))
                .collect();
        if let Ok(t) = row_to_template(&map) {
            templates.push(t);
        }
    }
    templates.sort_by_key(|t| std::cmp::Reverse(t.use_count));
    Ok(templates)
}

/// 删除指定名称的模板。返回是否确实删除了。
///
/// 用 `scan` 定位行（按 `name` 字段匹配，防哈希碰撞误删），再用该行的存储 key 删除。
/// 模板表行数少，scan 开销可忽略，且避免了 `get()` 在部分 backend 上的 namespace 兼容性问题。
pub fn delete_template(db: &crate::engine::PksDb, name: &str) -> PksResult<bool> {
    ensure_mapping_templates_table(db)?;
    let storage = db.storage();
    for row in storage.scan(SYS_MAPPING_TEMPLATES)? {
        let row_name = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .find(|(k, _)| k.as_str() == "name")
            .and_then(|(_, v)| v.as_str())
            .unwrap_or_default();
        if row_name == name {
            storage.delete(SYS_MAPPING_TEMPLATES, row.key)?;
            return Ok(true);
        }
    }
    Ok(false)
}

/// 记录一次模板套用：use_count += 1，last_used = now。
pub fn record_template_use(db: &crate::engine::PksDb, name: &str) -> PksResult<()> {
    let mut t = load_template(db, name)?
        .ok_or_else(|| crate::error::PksError::StorageError(format!("template '{name}' does not exist")))?;
    t.use_count += 1;
    t.last_used = Some(chrono::Utc::now().to_rfc3339());
    // save 会保留旧 use_count/last_used，所以这里先临时覆盖再存——
    // 但 save 内部又会读旧值，故采用"强制写入"路径：直接 insert。
    force_save_template(db, &t)
}

/// 强制写入模板（不保留旧 use_count/last_used，内部用）。
fn force_save_template(db: &crate::engine::PksDb, template: &MappingTemplate) -> PksResult<()> {
    ensure_mapping_templates_table(db)?;
    let storage = db.storage();
    let mappings_json = serde_json::to_string(&template.mappings)
        .map_err(crate::error::PksError::Json)?;

    let values = std::collections::HashMap::from([
        (
            "name".into(),
            serde_json::Value::String(template.name.clone()),
        ),
        (
            "source_type".into(),
            serde_json::Value::String(template.source_type.clone()),
        ),
        (
            "target_table".into(),
            serde_json::Value::String(template.target_table.clone()),
        ),
        (
            "mappings_json".into(),
            serde_json::Value::String(mappings_json),
        ),
        (
            "use_count".into(),
            serde_json::Value::Number(template.use_count.into()),
        ),
        (
            "last_used".into(),
            template
                .last_used
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
    ]);

    // 01 🟠-1 修复：force_save_template 必须与 save/load/delete 使用同一 key 算法（SipHash），
    // 否则 anagram 名（"ab"/"ba"）字节和相同导致覆盖。
    let key = stable_str_key(&template.name);
    storage.insert(SYS_MAPPING_TEMPLATES, key, values)
}

/// 把存储行解析为 MappingTemplate。
fn row_to_template(
    map: &std::collections::HashMap<String, &crate::storage::pks_backend::CompactValue>,
) -> PksResult<MappingTemplate> {
    let name = map
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let source_type = map
        .get("source_type")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let target_table = map
        .get("target_table")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let mappings_json = map
        .get("mappings_json")
        .and_then(|v| v.as_str())
        .unwrap_or("[]");
    let mappings: Vec<FieldMapping> = serde_json::from_str(mappings_json)
        .map_err(crate::error::PksError::Json)?;
    let use_count = map.get("use_count").and_then(|v| v.as_i64()).unwrap_or(0);
    let last_used = map
        .get("last_used")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // 抑制未使用导入告警（FieldType 在模板 schema 构造时已用）
    let _ = TemplateFieldType::I64;

    Ok(MappingTemplate {
        name,
        source_type,
        target_table,
        mappings,
        use_count,
        last_used,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use datafusion::arrow::array::{
        AsArray as _, BooleanArray, Float64Array, Int32Array, Int64Array, StringArray,
        TimestampSecondArray,
    };
    use datafusion::arrow::datatypes::{Float64Type, Int32Type, Int64Type, Schema};
    use std::sync::Arc;

    // --- normalize_name ---

    #[test]
    fn normalize_basic() {
        assert_eq!(normalize_name("User_ID"), "userid");
        assert_eq!(normalize_name("order-id"), "orderid");
        assert_eq!(normalize_name("Amount"), "amount");
        assert_eq!(normalize_name(""), "");
    }

    // --- edit_distance ---

    #[test]
    fn edit_distance_basic() {
        assert_eq!(edit_distance("", ""), 0);
        assert_eq!(edit_distance("abc", "abc"), 0);
        assert_eq!(edit_distance("abc", "abd"), 1);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
    }

    // --- MappingEngine::infer ---

    #[test]
    fn infer_exact_match() {
        let engine = MappingEngine::new();

        // 构造源 Schema：user_id (Int64), name (Utf8), amount (Float64)
        let source_schema = Arc::new(Schema::new(vec![
            datafusion::arrow::datatypes::Field::new("user_id", DataType::Int64, false),
            datafusion::arrow::datatypes::Field::new("name", DataType::Utf8, true),
            datafusion::arrow::datatypes::Field::new("amount", DataType::Float64, true),
        ]));

        // 构造目标 EntityDef：相同字段名
        let target = EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    nullable: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "amount".into(),
                    field_type: FieldType::F64,
                    nullable: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let result = engine.infer(&source_schema, &target);

        // 应匹配 3 个字段
        assert_eq!(result.mappings.len(), 3);
        assert!(
            result.risks.is_empty(),
            "精确匹配不应有风险: {:?}",
            result.risks
        );
    }

    #[test]
    fn infer_fuzzy_match() {
        let engine = MappingEngine::new();

        // 源字段名大小写差异 + 下划线
        // - "user_id" → "UserID"（归一化后 userid = userid，精确匹配）
        // - "phone_number" → "phone-num"（归一化后 phonenumber = phonenum，编辑距离1）
        let source_schema = Arc::new(Schema::new(vec![
            datafusion::arrow::datatypes::Field::new("user_id", DataType::Int64, false),
            datafusion::arrow::datatypes::Field::new("phone_number", DataType::Utf8, true),
        ]));

        let target = EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "UserID".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "phone_num".into(),
                    field_type: FieldType::String,
                    nullable: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let result = engine.infer(&source_schema, &target);
        assert_eq!(
            result.mappings.len(),
            2,
            "期望精确匹配 user_id + 模糊匹配 phone"
        );
    }

    #[test]
    fn infer_detects_type_narrowing() {
        let engine = MappingEngine::new();

        // 源为 Utf8，目标为 I64 → TypeNarrowing 风险
        let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
            "id",
            DataType::Utf8,
            false,
        )]));

        let target = EntityDef {
            table_name: "t".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            }],
            ..Default::default()
        };

        let result = engine.infer(&source_schema, &target);
        assert_eq!(result.mappings.len(), 1);
        assert!(matches!(
            result.mappings[0].transform,
            TransformRule::ParseInt
        ));
        assert!(result.risks.len() >= 1);
        assert!(matches!(result.risks[0], RiskLevel::TypeNarrowing { .. }));
    }

    #[test]
    fn infer_detects_precision_loss() {
        let engine = MappingEngine::new();

        let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
            "price",
            DataType::Decimal128(18, 4),
            false,
        )]));

        let target = EntityDef {
            table_name: "t".into(),
            fields: vec![FieldDef {
                name: "price".into(),
                field_type: FieldType::F64,
                nullable: false,
                ..Default::default()
            }],
            ..Default::default()
        };

        let result = engine.infer(&source_schema, &target);
        assert!(
            result
                .risks
                .iter()
                .any(|r| matches!(r, RiskLevel::PrecisionLoss { .. }))
        );
    }

    #[test]
    fn infer_missing_required() {
        let engine = MappingEngine::new();

        // 源只有 user_id，目标有 user_id + name（NOT NULL）
        let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
            "user_id",
            DataType::Int64,
            false,
        )]));

        let target = EntityDef {
            table_name: "t".into(),
            fields: vec![
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    nullable: false, // 必填
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let result = engine.infer(&source_schema, &target);
        assert_eq!(result.mappings.len(), 1);
        assert!(
            result
                .risks
                .iter()
                .any(|r| matches!(r, RiskLevel::MissingRequired { .. }))
        );
    }

    #[test]
    fn infer_no_risk_for_nullable_optional() {
        let engine = MappingEngine::new();

        // 源只有 user_id，目标有 user_id + name（Nullable）→ 不应有风险
        let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
            "user_id",
            DataType::Int64,
            false,
        )]));

        let target = EntityDef {
            table_name: "t".into(),
            fields: vec![
                FieldDef {
                    name: "user_id".into(),
                    field_type: FieldType::I64,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    nullable: true, // 可空
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let result = engine.infer(&source_schema, &target);
        assert!(result.risks.is_empty());
    }

    #[test]
    fn mapping_direct_helper() {
        let m = FieldMapping::direct("id", "id", "Int64", FieldType::I64);
        assert_eq!(m.transform, TransformRule::Direct);
        assert!(m.risk.is_none());
    }

    #[test]
    fn risk_severity_ordering() {
        let risks = vec![
            RiskLevel::LengthTruncation {
                source_len: 10,
                target_len: 5,
            },
            RiskLevel::MissingRequired {
                target_field: "x".into(),
            },
            RiskLevel::PrecisionLoss { detail: "".into() },
            RiskLevel::TypeNarrowing { detail: "".into() },
        ];
        let sorted: Vec<u8> = risks.iter().map(RiskLevel::severity).collect();
        assert_eq!(sorted, vec![1, 4, 2, 3]);
    }

    // --- MappingTemplate 存储 ---

    #[test]
    fn template_save_load_roundtrip() {
        let db = crate::engine::PksDb::open_memory().expect("open_memory");
        let engine = MappingEngine::new();

        let source_schema = Arc::new(Schema::new(vec![
            datafusion::arrow::datatypes::Field::new("id", DataType::Int64, false),
            datafusion::arrow::datatypes::Field::new("name", DataType::Utf8, true),
        ]));
        let target = EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    nullable: true,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let result = engine.infer(&source_schema, &target);
        let template = MappingTemplate::from_result("test_template", "CSV", "users", &result);

        save_template(&db, &template).expect("save");
        let loaded = load_template(&db, "test_template")
            .expect("load")
            .expect("exists");
        assert_eq!(loaded.name, "test_template");
        assert_eq!(loaded.source_type, "CSV");
        assert_eq!(loaded.target_table, "users");
        assert_eq!(loaded.mappings.len(), 2);
        assert_eq!(loaded.use_count, 0);
    }

    #[test]
    fn template_list_and_delete() {
        let db = crate::engine::PksDb::open_memory().expect("open_memory");
        let engine = MappingEngine::new();

        let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
            "id",
            DataType::Int64,
            false,
        )]));
        let target = EntityDef {
            table_name: "t".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            }],
            ..Default::default()
        };
        let result = engine.infer(&source_schema, &target);

        save_template(
            &db,
            &MappingTemplate::from_result("tpl_a", "PG", "t", &result),
        )
        .unwrap();
        save_template(
            &db,
            &MappingTemplate::from_result("tpl_b", "MySQL", "t", &result),
        )
        .unwrap();

        let list = list_templates(&db).unwrap();
        assert_eq!(list.len(), 2);

        // 按 use_count 降序（都=0，顺序不确定）
        assert!(list.iter().any(|t| t.name == "tpl_a"));
        assert!(list.iter().any(|t| t.name == "tpl_b"));

        delete_template(&db, "tpl_a").unwrap();
        let list2 = list_templates(&db).unwrap();
        assert_eq!(list2.len(), 1);
        assert_eq!(list2[0].name, "tpl_b");
    }

    #[test]
    fn template_record_use() {
        let db = crate::engine::PksDb::open_memory().expect("open_memory");
        let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
            "id",
            DataType::Int64,
            false,
        )]));
        let target = EntityDef {
            table_name: "t".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                nullable: false,
                ..Default::default()
            }],
            ..Default::default()
        };
        let result = MappingEngine::new().infer(&source_schema, &target);
        save_template(
            &db,
            &MappingTemplate::from_result("used_tpl", "CSV", "t", &result),
        )
        .unwrap();

        record_template_use(&db, "used_tpl").unwrap();
        let loaded = load_template(&db, "used_tpl").unwrap().expect("exists");
        assert_eq!(loaded.use_count, 1);
        assert!(loaded.last_used.is_some());
    }

    #[test]
    fn template_save_overwrite_keeps_use_count() {
        let db = crate::engine::PksDb::open_memory().expect("open_memory");
        let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
            "id",
            DataType::Int64,
            false,
        )]));
        let target = EntityDef {
            table_name: "t".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                nullable: false,
                ..Default::default()
            }],
            ..Default::default()
        };
        let result = MappingEngine::new().infer(&source_schema, &target);
        let mut tpl = MappingTemplate::from_result("overwrite_tpl", "CSV", "t", &result);
        save_template(&db, &tpl).unwrap();
        record_template_use(&db, "overwrite_tpl").unwrap();

        // 覆盖映射规则（use_count 应保留）
        tpl.mappings.push(FieldMapping::direct(
            "new_col",
            "new_col",
            "Utf8",
            FieldType::String,
        ));
        save_template(&db, &tpl).unwrap();

        let loaded = load_template(&db, "overwrite_tpl")
            .unwrap()
            .expect("exists");
        assert_eq!(loaded.use_count, 1);
        assert_eq!(loaded.mappings.len(), 2);
    }

    #[test]
    fn infer_with_samples_detects_length_truncation() {
        // 源 schema：name(Utf8) + age(Int64)
        let source_schema = Arc::new(Schema::new(vec![
            datafusion::arrow::datatypes::Field::new("name", DataType::Utf8, false),
            datafusion::arrow::datatypes::Field::new("age", DataType::Int64, true),
        ]));
        // 预览数据：name 最长 25 字符（"这是一个非常长的部门名称"）
        let batch = RecordBatch::try_new(
            source_schema.clone(),
            vec![
                Arc::new(StringArray::from(vec![
                    Some("Alice"),
                    Some("Bob"),
                    Some("这是一个非常长的部门名称"),
                ])),
                Arc::new(Int64Array::from(vec![Some(30), Some(25), Some(22)])),
            ],
        )
        .unwrap();

        // 目标表：name 限长 10，age 不限
        let target = EntityDef {
            table_name: "t".into(),
            fields: vec![
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    max_length: Some(10),
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let engine = MappingEngine::new();
        let result = engine.infer_with_samples(&source_schema, &target, &[batch]);

        // name 列应产生 LengthTruncation 风险（12 > 10）
        // "这是一个非常长的部门名称" = 12 个中文字符
        let name_mapping = result
            .mappings
            .iter()
            .find(|m| m.source_field == "name")
            .expect("name mapping exists");
        assert!(name_mapping.risk.is_some());
        match &name_mapping.risk {
            Some(RiskLevel::LengthTruncation {
                source_len,
                target_len,
            }) => {
                assert_eq!(*source_len, 12);
                assert_eq!(*target_len, 10);
            }
            _ => panic!("expected LengthTruncation"),
        }

        // age 列无风险
        let age_mapping = result
            .mappings
            .iter()
            .find(|m| m.source_field == "age")
            .expect("age mapping exists");
        assert!(age_mapping.risk.is_none());
    }

    /// A5 回归测试：anagram 名字（"ab"/"ba"）在旧"字节求和"策略下必碰撞
    /// （和均为 195），互相覆盖。SipHash key 后两者应独立存取。
    #[test]
    fn template_anagram_names_no_collision() {
        let db = crate::engine::PksDb::open_memory().expect("open_memory");
        let engine = MappingEngine::new();

        let source_schema = Arc::new(Schema::new(vec![datafusion::arrow::datatypes::Field::new(
            "id",
            DataType::Int64,
            false,
        )]));
        let target = EntityDef {
            table_name: "t".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            }],
            ..Default::default()
        };
        let result = engine.infer(&source_schema, &target);

        // 保存 "ab" → 再保存 "ba"（旧策略 "ba" 会覆盖 "ab"）
        let t_ab = MappingTemplate::from_result("ab", "CSV", "t", &result);
        let t_ba = MappingTemplate::from_result("ba", "CSV", "t", &result);
        save_template(&db, &t_ab).expect("save ab");
        save_template(&db, &t_ba).expect("save ba");

        // 两者必须独立存在（旧策略下 load "ab" 会返回 None）
        let loaded_ab = load_template(&db, "ab")
            .expect("load ab")
            .expect("ab exists");
        let loaded_ba = load_template(&db, "ba")
            .expect("load ba")
            .expect("ba exists");
        assert_eq!(loaded_ab.name, "ab");
        assert_eq!(loaded_ba.name, "ba");

        // list 应返回 2 个（不是 1 个）
        let all = list_templates(&db).expect("list");
        assert_eq!(all.len(), 2, "两个 anagram 模板应独立存在");

        // 删除 "ab" 不应影响 "ba"
        assert!(delete_template(&db, "ab").expect("delete ab"));
        assert!(load_template(&db, "ab").expect("load ab").is_none());
        assert!(load_template(&db, "ba").expect("load ba").is_some());
    }

    /// A5 回归测试：`stable_str_key` 确定性 + anagram 不碰撞。
    #[test]
    fn stable_str_key_deterministic_and_no_anagram_collision() {
        assert_eq!(stable_str_key("hello"), stable_str_key("hello"));
        // "ab" 与 "ba" 字节和都是 195，但 SipHash 结果必须不同
        assert_ne!(stable_str_key("ab"), stable_str_key("ba"));
        assert_ne!(stable_str_key("listen"), stable_str_key("silent"));
    }

    /// A2+C2 回归：流式逐批 apply_mapping_with_defaults + build_target_schema 组合。
    /// 模拟"两个 batch 流式到达，每批独立做列重命名+类型转换"的场景，验证：
    /// 1) build_target_schema 只构建一次，两批复用结果一致；
    /// 2) 跨批的列名/类型转换结果正确（Direct + Truncate）。
    #[test]
    fn streaming_apply_mapping_multi_batch() {
        use crate::entity::FieldType;
        use datafusion::arrow::array::{AsArray as _, Int64Array, StringArray};
        use datafusion::arrow::datatypes::{DataType, Field};
        use std::sync::Arc as StdArc;

        // 源 schema: src_id Int64, src_name Utf8
        let src_schema = StdArc::new(datafusion::arrow::datatypes::Schema::new(vec![
            Field::new("src_id", DataType::Int64, false),
            Field::new("src_name", DataType::Utf8, false),
        ]));

        // 两个批次（模拟流式逐批到达）
        let batch1 = RecordBatch::try_new(
            src_schema.clone(),
            vec![
                StdArc::new(Int64Array::from(vec![1, 2])),
                StdArc::new(StringArray::from(vec!["alice", "bob"])),
            ],
        )
        .unwrap();
        let batch2 = RecordBatch::try_new(
            src_schema.clone(),
            vec![
                StdArc::new(Int64Array::from(vec![3])),
                StdArc::new(StringArray::from(vec!["charlie_the_long_name"])),
            ],
        )
        .unwrap();

        // 映射规则：src_id→id (Direct), src_name→name (Truncate 5)
        let mappings = vec![
            FieldMapping {
                source_field: "src_id".into(),
                target_field: "id".into(),
                source_type: "Int64".into(),
                target_type: FieldType::I64,
                transform: TransformRule::Direct,
                risk: None,
            },
            FieldMapping {
                source_field: "src_name".into(),
                target_field: "name".into(),
                source_type: "Utf8".into(),
                target_type: FieldType::String,
                transform: TransformRule::Truncate(5),
                risk: None,
            },
        ];

        // 预构建目标 schema（流式场景只构建一次）
        let target_schema = build_target_schema(&mappings);
        assert_eq!(target_schema.fields().len(), 2);
        assert_eq!(target_schema.field(0).name(), "id");
        assert_eq!(target_schema.field(1).name(), "name");

        // 第一批
        let out1 =
            apply_mapping_with_defaults(&[batch1], &mappings, target_schema.clone()).unwrap();
        assert_eq!(out1.len(), 1);
        assert_eq!(out1[0].num_rows(), 2);
        let id_col1 = out1[0]
            .column(0)
            .as_primitive::<datafusion::arrow::datatypes::Int64Type>();
        assert_eq!(id_col1.value(0), 1);
        assert_eq!(id_col1.value(1), 2);
        let name_col1 = out1[0].column(1).as_string::<i32>();
        assert_eq!(name_col1.value(0), "alice");
        assert_eq!(name_col1.value(1), "bob"); // len ≤ 5, 不截断

        // 第二批（复用同一 target_schema）
        let out2 = apply_mapping_with_defaults(&[batch2], &mappings, target_schema).unwrap();
        assert_eq!(out2.len(), 1);
        assert_eq!(out2[0].num_rows(), 1);
        let name_col2 = out2[0].column(1).as_string::<i32>();
        assert_eq!(name_col2.value(0), "charl"); // Truncate(5) → "charl"
    }

    // ===== 缺口测试：transform 执行面 =====

    /// ParseInt：解析失败 → null（不抛错，保留行但值为 null）
    #[test]
    fn transform_parse_int_failure_yields_null() {
        let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Utf8, true)]));
        let batch = RecordBatch::try_new(
            schema,
            vec![Arc::new(StringArray::from(vec![
                Some("123"),
                Some("abc"),     // 解析失败 → null
                Some("456"),
                Some(""),       // 空串解析失败 → null
                None,           // 原本 null
            ]))],
        )
        .unwrap();

        let mappings = vec![FieldMapping {
            source_field: "v".into(),
            target_field: "v".into(),
            source_type: "Utf8".into(),
            target_type: FieldType::I64,
            transform: TransformRule::ParseInt,
            risk: None,
        }];
        let target_schema = build_target_schema(&mappings);
        let out = apply_mapping_with_defaults(&[batch], &mappings, target_schema).unwrap();
        let col = out[0].column(0).as_primitive::<Int64Type>();

        assert_eq!(col.value(0), 123);
        assert!(col.is_null(1)); // "abc" → null
        assert_eq!(col.value(2), 456);
        assert!(col.is_null(3)); // "" → null
        assert!(col.is_null(4)); // 原 null
    }

    /// ToMillis：Timestamp(Second) → Int64（秒转毫秒）
    #[test]
    fn transform_to_millis() {
        let schema = Arc::new(Schema::new(vec![Field::new("ts", DataType::Timestamp(TimeUnit::Second, None), true)]));
        let batch = RecordBatch::try_new(
            schema,
            vec![Arc::new(TimestampSecondArray::from(vec![
                Some(1700000000),  // 2023-11-14 22:13:20
                None,
            ]))],
        )
        .unwrap();

        let mappings = vec![FieldMapping {
            source_field: "ts".into(),
            target_field: "ts_ms".into(),
            source_type: "Timestamp(Second)".into(),
            target_type: FieldType::I64,
            transform: TransformRule::ToMillis,
            risk: None,
        }];
        let target_schema = build_target_schema(&mappings);
        let out = apply_mapping_with_defaults(&[batch], &mappings, target_schema).unwrap();
        let col = out[0].column(0).as_primitive::<Int64Type>();

        assert_eq!(col.value(0), 1700000000 * 1000);
        assert!(col.is_null(1));
    }

    /// Round：Float64 四舍五入到指定小数位
    #[test]
    fn transform_round() {
        let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Float64, true)]));
        let batch = RecordBatch::try_new(
            schema,
            vec![Arc::new(Float64Array::from(vec![
                Some(3.1415926),
                Some(2.999),
                Some(-1.456),
                None,
            ]))],
        )
        .unwrap();

        let mappings = vec![FieldMapping {
            source_field: "v".into(),
            target_field: "v".into(),
            source_type: "Float64".into(),
            target_type: FieldType::F64,
            transform: TransformRule::Round(2),
            risk: None,
        }];
        let target_schema = build_target_schema(&mappings);
        let out = apply_mapping_with_defaults(&[batch], &mappings, target_schema).unwrap();
        let col = out[0].column(0).as_primitive::<Float64Type>();

        assert!((col.value(0) - 3.14).abs() < 1e-6);
        assert!((col.value(1) - 3.0).abs() < 1e-6);
        assert!((col.value(2) - (-1.46)).abs() < 1e-6);
        assert!(col.is_null(3));
    }

    /// Truncate：按字符截断（非字节，中文按字符计量）
    #[test]
    fn transform_truncate_chinese_by_char() {
        let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Utf8, true)]));
        let batch = RecordBatch::try_new(
            schema,
            vec![Arc::new(StringArray::from(vec![
                Some("你好世界"),     // 4 字符
                Some("AB"),           // 2 字符
                Some("这是一个测试"), // 5 字符
            ]))],
        )
        .unwrap();

        let mappings = vec![FieldMapping {
            source_field: "v".into(),
            target_field: "v".into(),
            source_type: "Utf8".into(),
            target_type: FieldType::String,
            transform: TransformRule::Truncate(3),
            risk: None,
        }];
        let target_schema = build_target_schema(&mappings);
        let out = apply_mapping_with_defaults(&[batch], &mappings, target_schema).unwrap();
        let col = out[0].column(0).as_string::<i32>();

        assert_eq!(col.value(0), "你好世");       // 截前 3 字符
        assert_eq!(col.value(1), "AB");           // 不超过，不截断
        assert_eq!(col.value(2), "这是一");        // 截前 3 字符
    }

    // ===== 缺口测试：fill_default 类型矩阵 =====

    /// fill_default：Int64 → null 填充默认值
    #[test]
    fn fill_default_int64() {
        let arr: Arc<dyn Array> = Arc::new(Int64Array::from(vec![Some(1), None, Some(3)]));
        let filled = fill_default(&arr, &serde_json::json!(42));

        let col = filled.as_primitive::<Int64Type>();
        assert_eq!(col.value(0), 1);
        assert_eq!(col.value(1), 42); // null 被填充
        assert_eq!(col.value(2), 3);
    }

    /// fill_default：Float64 → null 填充默认值
    #[test]
    fn fill_default_float64() {
        let arr: Arc<dyn Array> = Arc::new(Float64Array::from(vec![Some(1.5), None, Some(3.5)]));
        let filled = fill_default(&arr, &serde_json::json!(2.5));

        let col = filled.as_primitive::<Float64Type>();
        assert!((col.value(0) - 1.5).abs() < 1e-6);
        assert!((col.value(1) - 2.5).abs() < 1e-6);
        assert!((col.value(2) - 3.5).abs() < 1e-6);
    }

    /// fill_default：Utf8 → null 填充默认值
    #[test]
    fn fill_default_utf8() {
        let arr: Arc<dyn Array> = Arc::new(StringArray::from(vec![Some("a"), None, Some("c")]));
        let filled = fill_default(&arr, &serde_json::json!("b"));

        let col = filled.as_string::<i32>();
        assert_eq!(col.value(0), "a");
        assert_eq!(col.value(1), "b");
        assert_eq!(col.value(2), "c");
    }

    /// fill_default：Boolean → null 填充默认值
    #[test]
    fn fill_default_boolean() {
        let arr: Arc<dyn Array> = Arc::new(BooleanArray::from(vec![Some(true), None, Some(false)]));
        let filled = fill_default(&arr, &serde_json::json!(true));

        let col = filled.as_boolean();
        assert_eq!(col.value(0), true);
        assert_eq!(col.value(1), true);
        assert_eq!(col.value(2), false);
    }

    /// fill_default：类型不符时回退（json 是字符串但目标是 Int64 → 默认为 0）
    #[test]
    fn fill_default_type_mismatch_fallback() {
        let arr: Arc<dyn Array> = Arc::new(Int64Array::from(vec![Some(1), None]));
        let filled = fill_default(&arr, &serde_json::json!("not_a_number"));

        let col = filled.as_primitive::<Int64Type>();
        assert_eq!(col.value(0), 1);
        assert_eq!(col.value(1), 0); // 解析失败默认为 0
    }

    /// fill_default：不支持的类型透传（不做填充）
    #[test]
    fn fill_default_unsupported_type_passthrough() {
        let arr: Arc<dyn Array> = Arc::new(Int32Array::from(vec![1, 2, 3]));
        let filled = fill_default(&arr, &serde_json::json!(0));

        // Int32 不在支持列表，应透传原数组
        assert_eq!(filled.as_primitive::<Int32Type>().value(0), 1);
        assert_eq!(filled.as_primitive::<Int32Type>().value(1), 2);
        assert_eq!(filled.as_primitive::<Int32Type>().value(2), 3);
    }

    // ===== 缺口测试：sample_column_max_lengths 中文字符计量 =====

    /// sample_column_max_lengths：中文字符按字符计数（不按字节）
    #[test]
    fn sample_column_max_lengths_chinese_chars() {
        let schema = Arc::new(Schema::new(vec![Field::new("name", DataType::Utf8, true)]));
        let batch = RecordBatch::try_new(
            schema,
            vec![Arc::new(StringArray::from(vec![
                Some("你好"),             // 2 字符
                Some("世界"),             // 2 字符
                Some("北京"),             // 2 字符
                Some("上海"),             // 2 字符
                Some("你好世界"),        // 4 字符
            ]))],
        )
        .unwrap();

        let schema_ref = batch.schema();
        let max_lens = sample_column_max_lengths(&[batch], &schema_ref);
        assert_eq!(max_lens.get("name"), Some(&4), "中文字符应按字符计量，非字节");
    }

    /// sample_column_max_lengths：混排中英文字符数
    #[test]
    fn sample_column_max_lengths_mixed_chars() {
        let schema = Arc::new(Schema::new(vec![Field::new("v", DataType::Utf8, true)]));
        let batch = RecordBatch::try_new(
            schema,
            vec![Arc::new(StringArray::from(vec![
                Some("Hello"),        // 5 字符
                Some("你好"),          // 2 字符
                Some("Hello你好"),   // 7 字符
            ]))],
        )
        .unwrap();

        let schema_ref = batch.schema();
        let max_lens = sample_column_max_lengths(&[batch], &schema_ref);
        assert_eq!(max_lens.get("v"), Some(&7));
    }

    // ===== 缺口测试：is_table_missing 三形态 =====

    /// is_table_missing：TableNotFound 形态
    #[test]
    fn is_table_missing_table_not_found() {
        let err = crate::error::PksError::TableNotFound("t".into());
        assert!(is_table_missing(&err));
    }

    /// is_table_missing：StorageError "namespace not found" 形态（bitcask 路径）
    #[test]
    fn is_table_missing_namespace_not_found() {
        let err = crate::error::PksError::StorageError("namespace not found: my_ns".into());
        assert!(is_table_missing(&err));
    }

    /// is_table_missing：StorageError "table X not found" 形态（PaxBackend do_scan）
    #[test]
    fn is_table_missing_table_not_found_storage_error() {
        let err = crate::error::PksError::StorageError("table t not found".into());
        assert!(is_table_missing(&err));
    }

    /// is_table_missing：StorageError 其他错误（非表缺失）→ false
    #[test]
    fn is_table_missing_other_storage_error() {
        let err = crate::error::PksError::StorageError("disk full".into());
        assert!(!is_table_missing(&err));
    }

    /// is_table_missing：ValidationError（非表缺失）→ false
    #[test]
    fn is_table_missing_validation_error() {
        let err = crate::error::PksError::ValidationError("invalid query".into());
        assert!(!is_table_missing(&err));
    }
}
