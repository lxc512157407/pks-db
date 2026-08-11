/// DSQP request structure, Default impl, and data access helpers
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

use super::operation::DsqpOperation;
use super::types::{AggregateSpec, OrderBy, Pagination};

/// 更新模式：PATCH = 增量合并（默认），PUT = 全量替换
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UpdateMode {
    #[default]
    Patch,
    Put,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpRequest {
    pub operation: DsqpOperation,
    pub table: String,
    #[serde(default)]
    pub filters: HashMap<String, Value>,
    #[serde(default)]
    pub fields: HashMap<String, Vec<String>>,
    /// 操作数据：对象=单条操作，数组=批量操作
    #[serde(default = "default_data")]
    pub data: Value,
    /// 更新模式：PATCH（增量合并）/ PUT（全量替换），默认 PATCH
    #[serde(default)]
    pub update_mode: UpdateMode,
    #[serde(default)]
    pub via: HashMap<String, String>,
    #[serde(default)]
    pub pagination: Option<Pagination>,
    #[serde(default)]
    pub order_by: Vec<OrderBy>,
    #[serde(default)]
    pub sensitive: Vec<String>,
    #[serde(default)]
    pub response_template: Option<Value>,
    #[serde(default)]
    pub distinct: bool,
    #[serde(default)]
    pub aggregate: Option<AggregateSpec>,
    #[serde(default)]
    pub vector: Option<Vec<f32>>,
    /// OPT-5: 客户端已归一化的向量（零预处理管道）
    ///
    /// 若提供此字段，服务端跳过归一化预处理直接搜索，减少 5-10% 搜索延迟。
    /// 客户端需保证向量已归一化到单位长度（L2 norm = 1）。
    #[serde(default)]
    pub vector_normalized: Option<Vec<f32>>,
    #[serde(default)]
    pub top_k: Option<usize>,
    #[serde(default)]
    pub score_threshold: Option<f32>,
    /// OPT-7: Prepared Filter ID（零解析过滤路径）
    ///
    /// 客户端预编译过滤条件后获得的 ID，后续查询携带此 ID，
    /// 服务端跳过过滤条件解析，直接使用已编译的过滤计划，降低 10-30% 查询延迟。
    ///
    /// P1 性能优化：使用 Arc<str> 替代 String 避免不必要的克隆开销。
    /// Filter ID 通常在多个请求间共享（只读），Arc 引用计数更高效。
    /// serde rc feature 已启用，Arc<str> 可正常序列化/反序列化。
    #[serde(default)]
    pub filter_id: Option<std::sync::Arc<str>>,
    #[serde(default)]
    pub query_text: Option<String>,
    #[serde(default)]
    pub rrf_k: Option<u32>,
    #[serde(default)]
    pub since: Option<u64>,
    /// TTL auto-expire (seconds), valid for insert/upsert only
    #[serde(default)]
    pub ttl: Option<u64>,
    /// Saga 步骤列表
    #[serde(default)]
    pub steps: Vec<crate::storage::saga::SagaStep>,
    /// Saga 补偿操作映射（step_name → compensation_step）
    #[serde(default)]
    pub compensations: HashMap<String, crate::storage::saga::SagaStep>,
    /// Pipeline 错误处理策略
    #[serde(default)]
    pub error_policy: Option<String>,
    /// Pipeline 错误处理步骤
    #[serde(default)]
    pub on_error: Vec<crate::storage::pipeline::PipelineStep>,
    /// Pipeline 步骤列表（串行，数组形式）
    #[serde(default)]
    pub pipeline_steps: Vec<crate::storage::pipeline::PipelineStep>,
    /// Pipeline 并行步骤（Map 形式，key=步骤名，无序并行执行）
    #[serde(default)]
    pub pipeline_steps_parallel: Option<HashMap<String, crate::storage::pipeline::PipelineStep>>,
    /// 去重阈值（DedupCheck/DedupFind 使用）
    #[serde(default)]
    pub dedup_threshold: Option<f64>,
    /// 图流边源节点（GraphAddEdge/GraphQueryEdge 使用）
    #[serde(default)]
    pub src: Option<String>,
    /// 图流边目标节点（GraphAddEdge/GraphQueryEdge 使用）
    #[serde(default)]
    pub dst: Option<String>,
    /// 图流边权重（GraphAddEdge 使用）
    #[serde(default)]
    pub weight: Option<u64>,
    /// 图流查询节点（GraphQueryDegree 使用）
    #[serde(default)]
    pub node: Option<String>,
    /// ALT-Index 查询键（AltIndexLookup 使用）
    #[serde(default)]
    pub key: Option<i64>,
    /// ALT-Index 插入值（AltIndexBuild 使用）
    #[serde(default)]
    pub value: Option<usize>,
    /// CAMAL 调优轮次（CamalTune 使用）
    #[serde(default)]
    pub tune_rounds: Option<u32>,
    /// KG 三元组 subject
    #[serde(default)]
    pub subject: Option<String>,
    /// KG 三元组 predicate
    #[serde(default)]
    pub predicate: Option<String>,
    /// KG 三元组 object
    #[serde(default)]
    pub object: Option<String>,
    /// KG 路径推理谓词链（逗号分隔）
    #[serde(default)]
    pub predicates: Option<String>,
    /// KG 传递闭包最大深度
    #[serde(default)]
    pub max_depth: Option<usize>,
    /// 列存扫描/聚合/过滤的目标列名
    #[serde(default)]
    pub column: Option<String>,
    /// 列存聚合类型 (count/sum/avg/min/max/count_distinct)
    #[serde(default)]
    pub agg_type: Option<String>,
    /// 列存过滤运算符 ($gt/$lt/$eq/$gte/$lte/$ne)
    #[serde(default)]
    pub filter_op: Option<String>,
    /// 列存过滤值
    #[serde(default)]
    pub filter_value: Option<serde_json::Value>,
    /// 备份/恢复路径（Backup/Restore 使用）
    #[serde(default)]
    pub backup_path: Option<String>,
    /// 向量字段名（多向量字段支持，默认 "$vector"）
    #[serde(default)]
    pub vector_field: Option<String>,
    /// JOIN 类型："inner"（默认）或 "left"（LEFT JOIN）
    #[serde(default)]
    pub join_type: Option<String>,
    // ── DSQP v1.5 协议字段 ──
    /// 仅校验不执行（dry_run: true 时只返回验证结果）
    #[serde(default)]
    pub dry_run: Option<bool>,
    /// 返回执行计划不实际执行（explain: true 时返回策略/索引/估算行数）
    #[serde(default)]
    pub explain: Option<bool>,
    /// 链路追踪 ID（贯穿请求生命周期，用于日志关联）
    #[serde(default)]
    pub trace_id: Option<String>,
    /// 幂等键（24h TTL，相同 key 返回首次结果）
    #[serde(default)]
    pub idempotency_key: Option<String>,
    /// 敏感操作确认令牌（admin/backup 等操作需要二次确认）
    #[serde(default)]
    pub confirm: Option<String>,
    /// memory 作用域: session / agent / user
    #[serde(default)]
    pub scope: Option<String>,
    /// 执行预算：为预算感知执行预留的节点/时间上限。
    #[serde(default)]
    pub budget: Option<RequestBudget>,
    /// PITR 时间旅行：来自 `FOR SYSTEM_TIME AS OF <lsn>`（sqlparser PksDialect 原生解析）。
    /// 存在时 executor 走 `pitr_scan_as_of` 回放 WAL，而非当前态 scan。
    #[serde(default)]
    pub as_of: Option<u64>,
}

/// DSQP 请求级执行预算。
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct RequestBudget {
    /// 最多访问节点数。
    #[serde(default)]
    pub max_nodes: Option<usize>,
    /// 最大执行时间（毫秒）。
    #[serde(default)]
    pub max_ms: Option<u64>,
}

fn default_data() -> Value {
    Value::Object(serde_json::Map::new())
}

impl Default for DsqpRequest {
    fn default() -> Self {
        Self {
            operation: DsqpOperation::Select,
            table: String::new(),
            filters: HashMap::new(),
            fields: HashMap::new(),
            data: Value::Object(serde_json::Map::new()),
            update_mode: UpdateMode::default(),
            via: HashMap::new(),
            pagination: None,
            order_by: Vec::new(),
            sensitive: Vec::new(),
            response_template: None,
            distinct: false,
            aggregate: None,
            vector: None,
            vector_normalized: None,
            top_k: None,
            score_threshold: None,
            filter_id: None,
            query_text: None,
            rrf_k: None,
            since: None,
            ttl: None,
            steps: Vec::new(),
            compensations: HashMap::new(),
            error_policy: None,
            on_error: Vec::new(),
            pipeline_steps: Vec::new(),
            pipeline_steps_parallel: None,
            dedup_threshold: None,
            src: None,
            dst: None,
            weight: None,
            node: None,
            key: None,
            value: None,
            tune_rounds: None,
            subject: None,
            predicate: None,
            object: None,
            predicates: None,
            max_depth: None,
            column: None,
            agg_type: None,
            filter_op: None,
            filter_value: None,
            backup_path: None,
            vector_field: None,
            join_type: None,
            dry_run: None,
            explain: None,
            trace_id: None,
            idempotency_key: None,
            confirm: None,
            scope: None,
            budget: None,
            as_of: None,
        }
    }
}

impl DsqpRequest {
    /// 获取请求关联的事务 ID（优先读取 via，兼容 data.transaction_id）
    pub fn transaction_id(&self) -> Option<&str> {
        self.via
            .get("transaction_id")
            .map(String::as_str)
            .or_else(|| self.data.get("transaction_id").and_then(Value::as_str))
    }

    /// 提取主键值用于分片路由
    ///
    /// 查找顺序：filters["id"] → filters["key"] → data["id"] → data["key"] → data 的 JSON hash
    pub fn get_primary_key(&self) -> i64 {
        // 1. 从 filters 提取
        for key in ["id", "key"] {
            if let Some(Value::Number(n)) = self.filters.get(key) {
                if let Some(v) = n.as_i64() {
                    return v;
                }
            }
        }
        // 2. 从 data 提取（单条操作）
        if let Value::Object(map) = &self.data {
            for key in ["id", "key"] {
                if let Some(Value::Number(n)) = map.get(key) {
                    if let Some(v) = n.as_i64() {
                        return v;
                    }
                }
            }
            // 3. 回退：JSON 序列化的哈希（保证确定性）
            if let Ok(json) = serde_json::to_string(&self.data) {
                let hash = fnv_hash_str(json.as_bytes());
                return (hash as i64).abs();
            }
        }
        // 4. 最终回退
        0
    }
}

/// FNV-1a 32-bit 哈希（辅助函数，用于主键回退）
fn fnv_hash_str(data: &[u8]) -> u32 {
    let mut hash: u32 = 2166136261;
    for byte in data {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(16777619);
    }
    hash
}

impl DsqpRequest {
    /// 获取 data 作为 HashMap（单条操作时使用）
    pub fn data_map(&self) -> HashMap<String, Value> {
        match &self.data {
            Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            Value::Array(arr) if !arr.is_empty() => arr
                .first()
                .and_then(|v| v.as_object())
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .unwrap_or_default(),
            _ => HashMap::new(),
        }
    }

    /// 是否为 PUT 模式（全量替换）
    pub fn is_put_mode(&self) -> bool {
        matches!(self.update_mode, UpdateMode::Put)
    }

    /// 获取 data 作为 Vec<HashMap>（批量操作时使用）
    pub fn data_array(&self) -> Vec<HashMap<String, Value>> {
        match &self.data {
            Value::Array(arr) => arr
                .iter()
                .filter_map(|v| v.as_object())
                .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                .collect(),
            Value::Object(map) if !map.is_empty() => {
                vec![map.iter().map(|(k, v)| (k.clone(), v.clone())).collect()]
            }
            _ => Vec::new(),
        }
    }

    /// data 是否为批量（数组）
    pub fn is_bulk(&self) -> bool {
        match &self.data {
            Value::Array(_) => true,
            _ => false,
        }
    }
}
