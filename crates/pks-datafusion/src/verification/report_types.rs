use super::*;
/// 验证状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    /// 全部通过（无错误）。
    Passed,
    /// 行数不一致。
    RowCountMismatch,
    /// 验证过程本身失败（查不到表等）。
    Failed,
}

/// 单字段抽样比对状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SampleStatus {
    /// 完全一致。
    Consistent,
    /// 可接受差异（如精度/字符集转换）。
    Warning,
    /// 不一致。
    Mismatch,
}

/// 单字段抽样比对结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SampleComparison {
    /// 行索引（从 0 开始）。
    pub row_index: usize,
    /// 字段名。
    pub field: String,
    /// 源值。
    pub source_value: serde_json::Value,
    /// 目标值。
    pub target_value: serde_json::Value,
    /// 比对状态。
    pub status: SampleStatus,
    /// 差异说明（一致时为空）。
    pub diff_note: String,
}

/// 完整验证报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationReport {
    /// 源表名。
    pub source_table: String,
    /// 目标表名。
    pub target_table: String,
    /// 源行数。
    pub source_row_count: u64,
    /// 目标行数。
    pub target_row_count: u64,
    /// 字段数量（源 schema 字段数）。
    pub field_count: usize,
    /// 目标字段数量（目标 entity 字段数，无 entity 时为 0）。
    pub target_field_count: usize,
    /// 主键重复数（目标表主键值出现 >1 次的重复条目总数）。
    pub pk_duplicate_count: u64,
    /// 主键重复值示例（最多 10 个）。
    pub pk_duplicate_samples: Vec<String>,
    /// 空值丢失数（源非空 → 目标变空的字段数，基于抽样）。
    pub null_loss_count: u64,
    /// 空值丢失明细（抽样中检测到的 null 丢失）。
    pub null_loss_samples: Vec<SampleComparison>,
    /// 错误列表（行数不一致等硬错误）。
    pub errors: Vec<String>,
    /// 精度/类型风险警告（非致命）。
    pub precision_warnings: Vec<String>,
    /// 抽样比对明细。
    pub sample_results: Vec<SampleComparison>,
    /// 验证时间（RFC3339 UTC）。
    pub verified_at: String,
    /// 汇总状态。
    pub status: VerificationStatus,
}

impl VerificationReport {
    /// 是否通过（无错误）。
    pub fn is_passed(&self) -> bool {
        self.status == VerificationStatus::Passed
    }

    /// 行数差异（源 - 目标）。
    pub fn row_count_diff(&self) -> i64 {
        self.source_row_count as i64 - self.target_row_count as i64
    }
}

// ===== 核心函数 =====

