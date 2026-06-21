//! GPTuner 辅助类型与工具函数（从 gptuner.rs 拆分）
//!
//! 实现成熟度: [Partial]
//!
//! 包含独立的数据结构定义和格式化辅助函数，
//! 不依赖 GPTuner 主结构体状态。

use std::collections::HashMap;

use super::litune::TunableParam;

/// 数据集特征画像
#[derive(Debug, Clone)]
pub struct DatasetProfile {
    /// 向量数量
    pub vector_count: usize,
    /// 向量维度
    pub dimensions: usize,
    /// 平均查询延迟（微秒）
    pub avg_query_latency_us: f32,
    /// 目标召回率
    pub target_recall: f32,
    /// 过滤选择率（0.0~1.0，1.0=无过滤）
    pub filter_selectivity: f32,
    /// 数据增长速率（向量/天）
    pub growth_rate: usize,
    /// 是否有 SSD
    pub has_ssd: bool,
    /// 可用内存（MB）
    pub memory_mb: usize,
}

/// GPTuner 统计
#[derive(Debug, Clone)]
pub struct GPTunerStats {
    pub recommendation_count: usize,
    pub initialized: bool,
    pub best_params: HashMap<TunableParam, usize>,
    pub last_confidence: f32,
}

/// 格式化向量数量为人类可读字符串（K/M 后缀）
pub(super) fn format_count(n: usize) -> String {
    match n {
        0..=999 => format!("{}", n),
        1_000..=999_999 => format!("{:.0}K", n as f32 / 1000.0),
        _ => format!("{:.1}M", n as f32 / 1_000_000.0),
    }
}
