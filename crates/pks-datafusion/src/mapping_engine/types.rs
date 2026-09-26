use super::*;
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
pub(crate) fn max_char_width(dt: &DataType) -> Option<usize> {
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

