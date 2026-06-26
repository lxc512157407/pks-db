use serde::{Deserialize, Serialize};

/// HourglassSketch 配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HourglassConfig {
    /// Stage 1 行数（哈希函数数量）
    pub rows: usize,
    /// Stage 1 列数（每行计数器数量）
    pub cols: usize,
    /// Stage 2 行数（精确层）
    pub heavy_rows: usize,
    /// Stage 2 列数
    pub heavy_cols: usize,
    /// 重量级阈值（超过此值的边进入 Stage 2）
    pub heavy_threshold: u64,
}

impl Default for HourglassConfig {
    fn default() -> Self {
        HourglassConfig {
            rows: 4,
            cols: 1024,
            heavy_rows: 4,
            heavy_cols: 256,
            heavy_threshold: 10,
        }
    }
}

/// 边条目（Stage 2 存储）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeEntry {
    pub src: String,
    pub dst: String,
    pub weight: u64,
}

/// 节点度数信息
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NodeDegree {
    /// 出度
    pub out_degree: u64,
    /// 入度
    pub in_degree: u64,
    /// 总权重
    pub total_weight: u64,
}

/// 边查询结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeQueryResult {
    pub src: String,
    pub dst: String,
    pub estimated_weight: u64,
    pub is_heavy: bool,
}

/// 度数查询结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DegreeQueryResult {
    pub node: String,
    pub out_degree: u64,
    pub in_degree: u64,
    pub total_weight: u64,
}
