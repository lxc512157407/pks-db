/// 向量流处理引擎 (VectraFlow — CIDR 2025)
///
/// 将向量搜索作为流处理算子，支持:
/// - 向量流过滤: 实时过滤语义相似的向量
/// - 向量流 Top-K: 维护持续更新的 Top-K 结果
/// - 向量流 Join: 两个向量流的语义 Join
/// - 向量流去重: 实时近重复检测
///
/// 应用场景:
/// - 版权检测: 实时检测侵权内容
/// - 实时监控: 持续匹配异常模式
/// - 持续 RAG: 流式检索增强生成
///
/// 接入状态（防误报说明，Q28 已交叉验证）：
/// - 本模块是独立子系统，当前仅在 `v5_advantage_report.rs` 测试中使用
/// - 未接入 executor 主路径（架构决策：流式 API 与 DSQP 请求/响应模型不同构）
/// - 非死代码：测试覆盖完整，保留用于未来流式 DSQP 扩展
/// - 如需移除，需同步移除 tests/v5_advantage_report.rs 中的 sec3_vector_stream
use std::collections::HashMap;

use super::distance::{distance, DistanceMetric};
use super::hnsw::VectorId;

/// 流处理算子类型
#[derive(Debug, Clone)]
pub enum StreamOperator {
    /// 语义过滤: 只通过距离 < threshold 的向量
    Filter {
        threshold: f32,
        /// 参考向量（过滤目标）
        reference: Vec<f32>,
    },
    /// Top-K 维护: 持续跟踪最近的 K 个向量
    TopK {
        k: usize,
        buffer: Vec<(VectorId, Vec<f32>, f32)>,
    },
    /// 近重复去重: 过滤与已有向量距离 < threshold 的新向量
    Dedup {
        threshold: f32,
        seen: HashMap<VectorId, Vec<f32>>,
    },
    /// 向量 Join: 与另一个流做语义关联
    Join {
        threshold: f32,
        other_stream: Vec<(VectorId, Vec<f32>)>,
        matches: Vec<(VectorId, VectorId, f32)>,
    },
}

/// 流事件
#[derive(Debug, Clone)]
pub enum StreamEvent {
    /// 新向量到达
    Insert { id: VectorId, vector: Vec<f32> },
    /// 向量删除
    Delete { id: VectorId },
    /// 查询请求（触发实时检索）
    Query { vector: Vec<f32>, k: usize },
    /// 窗口滑动（时间窗口/计数窗口）
    Tick,
}

/// 流处理结果
#[derive(Debug, Clone)]
pub enum StreamResult {
    /// 过滤通过
    Passed { id: VectorId, dist: f32 },
    /// 过滤未通过
    Filtered { id: VectorId, dist: f32 },
    /// Top-K 更新
    TopKUpdate { top_k: Vec<(VectorId, f32)> },
    /// 去重结果
    DedupResult {
        id: VectorId,
        is_duplicate: bool,
        nearest_id: Option<VectorId>,
    },
    /// Join 结果
    JoinResult {
        matches: Vec<(VectorId, VectorId, f32)>,
    },
    /// 查询结果
    QueryResult { results: Vec<(VectorId, f32)> },
    /// 无操作
    Noop,
}

/// 向量流处理引擎配置
#[derive(Debug, Clone)]
pub struct VectorStreamConfig {
    /// 距离度量
    pub metric: DistanceMetric,
    /// 维度
    pub dim: usize,
    /// 默认过滤阈值
    pub default_threshold: f32,
    /// 默认 Top-K 大小
    pub default_k: usize,
}

impl Default for VectorStreamConfig {
    fn default() -> Self {
        Self {
            metric: DistanceMetric::Cosine,
            dim: 128,
            default_threshold: 0.1,
            default_k: 10,
        }
    }
}

/// 向量流处理引擎
pub struct VectorStreamEngine {
    config: VectorStreamConfig,
    /// 活跃算子列表
    operators: Vec<StreamOperator>,
    /// 已处理的向量数
    processed_count: u64,
}

impl VectorStreamEngine {
    pub fn new(config: VectorStreamConfig) -> Self {
        Self {
            config,
            operators: Vec::new(),
            processed_count: 0,
        }
    }

    /// 添加流处理算子
    pub fn add_operator(&mut self, op: StreamOperator) {
        self.operators.push(op);
    }

    /// 处理流事件，返回所有算子的处理结果
    pub fn process(&mut self, event: StreamEvent) -> Vec<StreamResult> {
        self.processed_count += 1;
        let mut results = Vec::new();
        let mut operators = std::mem::take(&mut self.operators);

        match event {
            StreamEvent::Insert { id, vector } => {
                for op in &mut operators {
                    results.push(self.process_insert(op, id, &vector));
                }
            }
            StreamEvent::Delete { id } => {
                for op in &mut operators {
                    if let StreamOperator::Dedup { seen, .. } = op {
                        seen.remove(&id);
                    }
                }
                results.push(StreamResult::Noop);
            }
            StreamEvent::Query { vector, k } => {
                for op in &mut operators {
                    results.push(self.process_query(op, &vector, k));
                }
            }
            StreamEvent::Tick => {
                results.push(StreamResult::Noop);
            }
        }

        self.operators = operators;
        results
    }

    /// 处理插入事件
    fn process_insert(
        &mut self,
        op: &mut StreamOperator,
        id: VectorId,
        vector: &[f32],
    ) -> StreamResult {
        match op {
            StreamOperator::Filter {
                threshold,
                reference,
            } => {
                let dist = distance(vector, reference, self.config.metric);
                if dist <= *threshold {
                    StreamResult::Passed { id, dist }
                } else {
                    StreamResult::Filtered { id, dist }
                }
            }
            StreamOperator::TopK { k, buffer } => {
                // 计算与参考向量的距离（使用第一个 buffer 项作为参考）
                let ref_vec = if let Some((_, v, _)) = buffer.first() {
                    v.clone()
                } else {
                    vector.to_vec()
                };
                let dist = distance(vector, &ref_vec, self.config.metric);

                // 插入并维护 Top-K
                buffer.push((id, vector.to_vec(), dist));
                // 按距离排序（小距离优先 = 最近邻）
                buffer.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
                buffer.truncate(*k);

                let top_k: Vec<(VectorId, f32)> =
                    buffer.iter().map(|(id, _, d)| (*id, *d)).collect();
                StreamResult::TopKUpdate { top_k }
            }
            StreamOperator::Dedup { threshold, seen } => {
                let mut is_dup = false;
                let mut nearest_id = None;
                let mut min_dist = f32::MAX;

                for (&existing_id, existing_vec) in seen.iter() {
                    let dist = distance(vector, existing_vec, self.config.metric);
                    if dist < min_dist {
                        min_dist = dist;
                        nearest_id = Some(existing_id);
                    }
                    if dist <= *threshold {
                        is_dup = true;
                    }
                }

                if !is_dup {
                    seen.insert(id, vector.to_vec());
                }

                StreamResult::DedupResult {
                    id,
                    is_duplicate: is_dup,
                    nearest_id,
                }
            }
            StreamOperator::Join {
                threshold,
                other_stream,
                matches,
            } => {
                let mut new_matches = Vec::new();
                for &(other_id, ref other_vec) in other_stream.iter() {
                    let dist = distance(vector, other_vec, self.config.metric);
                    if dist <= *threshold {
                        new_matches.push((id, other_id, dist));
                    }
                }
                matches.extend(new_matches.clone());
                StreamResult::JoinResult {
                    matches: new_matches,
                }
            }
        }
    }

    /// 处理查询事件
    fn process_query(&self, op: &StreamOperator, query: &[f32], k: usize) -> StreamResult {
        match op {
            StreamOperator::TopK { buffer, .. } => {
                let mut scored: Vec<(VectorId, f32)> = buffer
                    .iter()
                    .map(|(id, v, _)| (*id, distance(query, v, self.config.metric)))
                    .collect();
                scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                scored.truncate(k);
                StreamResult::QueryResult { results: scored }
            }
            StreamOperator::Dedup { seen, .. } => {
                let mut scored: Vec<(VectorId, f32)> = seen
                    .iter()
                    .map(|(id, v)| (*id, distance(query, v, self.config.metric)))
                    .collect();
                scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                scored.truncate(k);
                StreamResult::QueryResult { results: scored }
            }
            _ => StreamResult::Noop,
        }
    }

    /// 流引擎统计
    pub fn stats(&self) -> StreamStats {
        StreamStats {
            operator_count: self.operators.len(),
            processed_count: self.processed_count,
        }
    }
}

/// 流引擎统计
#[derive(Debug, Clone)]
pub struct StreamStats {
    pub operator_count: usize,
    pub processed_count: u64,
}
