/// DSQP request structure, Default impl, and data access helpers
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

use crate::protocol_types::operation::DsqpOperation;
use crate::protocol_types::types::{AggregateSpec, OrderBy, Pagination};

/// 更新模式：PATCH = 增量合并（默认），PUT = 全量替换
#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum UpdateMode {
    #[default]
    Patch,
    Put,
}

/// Upsert 冲突动作（对应 SQL 的 `ON CONFLICT ... DO UPDATE/DO NOTHING`、
/// `ON DUPLICATE KEY UPDATE`、`REPLACE INTO`、`INSERT OR REPLACE/IGNORE`）。
///
/// 仅当 `operation` 为 `Upsert` / `BulkUpsert` 时生效；缺省 `None` 表示整行覆盖语义
/// （等价于 `REPLACE INTO`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub enum UpsertClause {
    /// 冲突时整行覆盖（REPLACE INTO / INSERT OR REPLACE，或默认语义）。
    /// 与既有 upsert 行为一致：用输入行全量替换已存在行。
    #[default]
    Replace,
    /// 冲突时跳过（ON CONFLICT DO NOTHING / INSERT OR IGNORE）：
    /// 已存在则原样返回，不写入。
    DoNothing,
    /// 冲突时按指定列更新（ON CONFLICT DO UPDATE SET ... / ON DUPLICATE KEY UPDATE ...）。
    /// 值为已解析的列→值映射；`excluded.col` 在翻译期即对位输入行求值。
    Update(HashMap<String, Value>),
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
    /// 请求侧 Arrow 载荷：base64(Arrow IPC stream)（对称响应侧 `data_arrow`）。
    ///
    /// 仅 BulkInsert 支持：存在时 executor 解码为行集**替代** `data`（data 保持
    /// 缺省空对象，wire 零变化）。二进制载荷不走 JSON 节点计数（base64 字符串
    /// = 1 节点），宽表大批量灌入不再触发 100k 节点门；解码后仍受 10k 行门
    /// 与 16MB data 门之外的独立字节门（MAX_DATA_ARROW_SIZE）约束。
    /// 非 BulkInsert 操作携带本字段 → `INVALID_REQUEST`（fail-closed，防载荷混淆）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_arrow: Option<String>,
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
    pub steps: Vec<crate::saga_types::SagaStep>,
    /// Saga 补偿操作映射（step_name → compensation_step）
    #[serde(default)]
    pub compensations: HashMap<String, crate::saga_types::SagaStep>,
    /// Pipeline 错误处理策略
    #[serde(default)]
    pub error_policy: Option<String>,
    /// Pipeline 错误处理步骤
    #[serde(default)]
    pub on_error: Vec<crate::pipeline_types::PipelineStep>,
    /// Pipeline 步骤列表（串行，数组形式）
    #[serde(default)]
    pub pipeline_steps: Vec<crate::pipeline_types::PipelineStep>,
    /// Pipeline 并行步骤（Map 形式，key=步骤名，无序并行执行）
    #[serde(default)]
    pub pipeline_steps_parallel: Option<HashMap<String, crate::pipeline_types::PipelineStep>>,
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
    /// Admin 子动作（`operation: Admin` 时必填：create_table / list_tables /
    /// get_stats / get_intent_policy / set_intent_policy /
    /// add_intent_label / revoke_intent_label）。
    #[serde(default)]
    pub action: Option<String>,
    /// 向量字段名（多向量字段支持，默认 "$vector"）
    #[serde(default)]
    pub vector_field: Option<String>,
    /// 向量回读开关（AI 原生）：true 时向量搜索/混合搜索结果额外携带 `$vector`
    /// 原向量（从 `Row.system_values` 精确回带，逐位等于插入时的值）。默认 false，
    /// 保持现有 `_id`+`_score` 行为不变。详见 `docs/design/vector-durability.md`。
    #[serde(default)]
    pub with_vector: bool,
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
    /// plan64：AS OF 时间轴声明——`true` = `as_of` 是 commit_ts（文件快照代际轴，
    /// executor 走 `PaxBackend::scan_table_as_of`）；`false`/`None` = LSN（WAL 回放轴，
    /// 原语义不变）。SQL 面由 `FOR SYSTEM_TIME AS OF TIMESTAMP <n>` 置位；裸数字
    /// `FOR SYSTEM_TIME AS OF <n>` 保持 LSN（零行为变更）。两轴并存不改写历史语义。
    #[serde(default)]
    pub as_of_commit_ts: Option<bool>,
    // ── DSQP v1.6 意图闸门（§10.3.16，plan37）──
    /// 意图声明容器（why 标签 / note 备注 / approval 审批凭据 / confirm_token 确认令牌）。
    /// 毁灭性操作缺 `meta.why` → `META_WHY_REQUIRED`；确认重发时原样携带 token。
    #[serde(default)]
    pub meta: Option<RequestMeta>,
    /// 响应载荷格式协商：`None | "json"`（默认，现行为）| `"arrow"`（S4 生效：
    /// `data_arrow` = base64(Arrow IPC stream)；非法值 → `INVALID_REQUEST`）。
    #[serde(default)]
    pub response_format: Option<String>,
    /// 协议版本协商（spec §10.3.3，plan35 落地）：客户端声明的 DSQP wire 版本。
    ///
    /// 语义（"加不加删"原则）：`None` = 按服务端当前版本处理（响应不回显版本
    /// 字段——wire 零变化）；声明 ≤ 当前版本（`"1.0"`..=`"1.6"`）→ 放行，响应
    /// 回显 `protocol_version` + `supported_operations`；声明更高/非法格式 →
    /// `INVALID_REQUEST`（fail-closed：静默按旧语义解释未知版本 = 静默错误
    /// 结果，重于拒绝）。HTTP 面亦接受 `DSQP-Version` header（请求体优先）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    // ── DSQP v1.6 `x-` 命名空间扩展点（spec 变更日志 :1843）──
    /// Upsert 冲突动作（见 [`UpsertClause`]）。仅 operation 为 Upsert/BulkUpsert 时生效。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upsert: Option<UpsertClause>,
    /// 客户端自定义扩展键（wire 上即顶层 `x-*` 字段；serde flatten 收集）。
    /// 引擎不解释内容——透传到审计 extend（`x_extensions` 键）与响应回显。
    /// 非 `x-` 前缀的未知字段仍被 serde 忽略（deny 不开，向前兼容）。
    #[serde(flatten, skip_serializing_if = "x_extensions_is_empty")]
    pub x_extensions: std::collections::HashMap<String, Value>,
}

/// `x_extensions` 空判（skip_serializing_if 用；空 map 不产生 wire 字段）。
fn x_extensions_is_empty(m: &std::collections::HashMap<String, Value>) -> bool {
    m.is_empty()
}

impl DsqpRequest {
    /// P1-H3：生成**结构化查询描述**（非 SQL 原文）。
    ///
    /// DSQP 是结构化协议，没有 raw-SQL 操作变体，因此 `QueryCtx.statement`
    /// 从不携带 SQL 原文（此前 `dispatch_entry`/`select_*` 只填表名，是"假 SQL"）。
    /// 这里改成机器可读的结构化描述，供 `on_query`/`before_scan`/`on_result` 钩子做
    /// **结构化查询策略**（按 operation / table / 过滤字段 / 投影字段 允许·拒绝），
    /// 比假 SQL 更有用，也贴合 DSQP"避免 raw SQL"的哲学。
    ///
    /// 若未来新增 raw-SQL 透传操作，SQL 原文经 `via["sql"]` 并入本描述即可，协议保持干净。
    /// 字段名保留 `statement`（不改名 `query_description`）以零破坏既有钩子契约。
    pub fn query_description(&self) -> String {
        let filter_keys: Vec<&str> = self.filters.keys().map(|s| s.as_str()).collect();
        let field_keys: Vec<&str> = self.fields.keys().map(|s| s.as_str()).collect();
        format!(
            "DSQP op={:?} table={} filters=[{}] fields=[{}]",
            self.operation,
            self.table,
            filter_keys.join(","),
            field_keys.join(","),
        )
    }
}

/// DSQP v1.6 意图声明容器（§10.3.16）。
///
/// 全字段可选：闸门按操作性质逐层要求（L1 缺 why 拒绝；L2 pending 后
/// 重发必须携带 `confirm_token` 且 `why` 与首发一致——token 指纹绑定原值）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RequestMeta {
    /// 意图标签：`^[a-z][a-z0-9_]*$`（见 [`is_valid_why_label`]）。
    /// 毁灭性操作必填；确认期间不得更换（token 指纹含原值，ADR-039）。
    #[serde(default)]
    pub why: Option<String>,
    /// 自由文本备注（审计原值留痕，不参与判定）。
    #[serde(default)]
    pub note: Option<String>,
    /// L3 审批凭据（record-only 档仅格式校验 + 留痕；verify 档走 ApprovalVerifier）。
    #[serde(default)]
    pub approval: Option<Value>,
    /// L2 确认令牌：`pending_confirmation` 响应原样重发；按认证主体作用域隔离（ADR-039）。
    #[serde(default)]
    pub confirm_token: Option<String>,
}

/// `meta.why` 标签格式校验：`^[a-z][a-z0-9_]*$`
/// （首字符小写字母，后续为小写字母/数字/下划线；DSQP v1.6 §10.3.16）。
pub fn is_valid_why_label(label: &str) -> bool {
    let mut chars = label.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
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
            data_arrow: None,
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
            action: None,
            vector_field: None,
            with_vector: false,
            join_type: None,
            dry_run: None,
            explain: None,
            trace_id: None,
            idempotency_key: None,
            scope: None,
            budget: None,
            as_of: None,
            as_of_commit_ts: None,
            meta: None,
            response_format: None,
            protocol_version: None,
            upsert: None,
            x_extensions: std::collections::HashMap::new(),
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
            if let Some(Value::Number(n)) = self.filters.get(key)
                && let Some(v) = n.as_i64()
            {
                return v;
            }
        }
        // 2. 从 data 提取（单条操作）
        if let Value::Object(map) = &self.data {
            for key in ["id", "key"] {
                if let Some(Value::Number(n)) = map.get(key)
                    && let Some(v) = n.as_i64()
                {
                    return v;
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
        matches!(&self.data, Value::Array(_))
    }
}

#[cfg(test)]
mod v16_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn meta_roundtrip() {
        let json = r#"{"operation":"delete","table":"t","filters":{},
            "meta":{"why":"migration_cleanup","note":"purge stale rows",
                    "approval":{"ticket":"OPS-42"}}}"#;
        let req: DsqpRequest = serde_json::from_str(json).unwrap();
        let meta = req.meta.as_ref().expect("meta parsed");
        assert_eq!(meta.why.as_deref(), Some("migration_cleanup"));
        assert_eq!(meta.note.as_deref(), Some("purge stale rows"));
        assert!(meta.approval.is_some());
        assert!(meta.confirm_token.is_none());
        // 序列化往返：容器字段原样保留
        let back = serde_json::to_value(&req).unwrap();
        assert_eq!(
            back["meta"]["why"].as_str(),
            Some("migration_cleanup")
        );
    }

    #[test]
    fn wire_compat_meta_and_response_format_default_absent() {
        // v1.5 请求（无 meta/response_format）反序列化为 None——wire 零变化
        let req: DsqpRequest =
            serde_json::from_str(r#"{"operation":"select","table":"t"}"#).unwrap();
        assert!(req.meta.is_none());
        assert!(req.response_format.is_none());
        // None 字段序列化为 null（与 idempotency_key 等既有 Option 字段同款 wire 行为）
        let back = serde_json::to_value(&req).unwrap();
        assert!(back["meta"].is_null());
    }

    #[test]
    fn why_label_validation() {
        assert!(is_valid_why_label("migration_cleanup"));
        assert!(is_valid_why_label("a"));
        assert!(is_valid_why_label("ops2purge"));
        // 大写 / 数字开头 / 空串 / 连字符 / 空格 → 拒
        assert!(!is_valid_why_label("Migration"));
        assert!(!is_valid_why_label("2ops"));
        assert!(!is_valid_why_label(""));
        assert!(!is_valid_why_label("ops-purge"));
        assert!(!is_valid_why_label("ops purge"));
    }

    #[test]
    fn response_format_passthrough() {
        let req: DsqpRequest = serde_json::from_str(
            r#"{"operation":"select","table":"t","response_format":"arrow"}"#,
        )
        .unwrap();
        assert_eq!(req.response_format.as_deref(), Some("arrow"));
    }

    // ── v1.6 x- 扩展点（spec :1843）──

    #[test]
    fn x_extensions_collect_and_roundtrip() {
        // 顶层 x-* 字段被 flatten 收集进 x_extensions
        let req: DsqpRequest = serde_json::from_str(
            r#"{"operation":"select","table":"t","x-trace-src":"cli","x-tenant":"acme"}"#,
        )
        .unwrap();
        assert_eq!(req.x_extensions.get("x-trace-src"), Some(&json!("cli")));
        assert_eq!(req.x_extensions.get("x-tenant"), Some(&json!("acme")));
        // 序列化回顶层 x-*（flatten 对称）
        let back = serde_json::to_value(&req).unwrap();
        assert_eq!(back["x-trace-src"], json!("cli"));
        assert_eq!(back["x-tenant"], json!("acme"));
    }

    #[test]
    fn x_extensions_empty_zero_wire_change() {
        // 无 x-* 字段的请求：x_extensions 空 map 不产生任何 wire 字段
        let req: DsqpRequest =
            serde_json::from_str(r#"{"operation":"select","table":"t"}"#).unwrap();
        assert!(req.x_extensions.is_empty());
        let v = serde_json::to_value(&req).unwrap();
        assert!(
            v.as_object().unwrap().keys().all(|k| !k.starts_with("x-")),
            "空扩展不应产生 x-* wire 字段"
        );
    }

    #[test]
    fn x_extensions_accept_structured_values() {
        // x-* 值可为任意 JSON（对象/数组），引擎不解释
        let req: DsqpRequest = serde_json::from_str(
            r#"{"operation":"select","table":"t","x-canvas":{"page":1,"tags":["a","b"]}}"#,
        )
        .unwrap();
        let v = req.x_extensions.get("x-canvas").unwrap();
        assert_eq!(v["page"], json!(1));
        assert_eq!(v["tags"][1], json!("b"));
    }
}
