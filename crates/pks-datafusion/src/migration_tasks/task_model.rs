use super::*;
/// 迁移任务。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationTask {
    /// 任务 ID（唯一标识，如 `task_20260802_001`）。
    pub task_id: String,
    /// 任务名称。
    pub name: String,
    /// 源表（外部表名或文件路径）。
    pub source: String,
    /// 目标 PKS 表名。
    pub target: String,
    /// 写入模式。
    #[serde(default = "default_write_mode")]
    pub write_mode: String,
    /// WHERE 条件（路径A="1=1"，路径B=按需条件）。
    #[serde(default)]
    pub condition: String,
    /// 当前状态。
    pub status: TaskStatus,
    /// 已处理行数。
    #[serde(default)]
    pub rows_processed: i64,
    /// 总行数（0 表示未知）。
    #[serde(default)]
    pub total_rows: i64,
    /// 跳过行数（类型转换失败）。
    #[serde(default)]
    pub rows_skipped: i64,
    /// 断点续传：最后处理的行偏移。
    #[serde(default)]
    pub last_offset: i64,
    /// 批次大小。
    #[serde(default = "default_batch_size")]
    pub batch_size: i64,
    // ===== §十 性能调优配置 =====
    /// 并行度（Arrow 解码并行线程数，写入仍串行因表级 2PL 锁）。
    #[serde(default = "default_parallelism")]
    pub parallelism: i64,
    /// 缓冲区大小（MB）。
    #[serde(default = "default_buffer_mb")]
    pub buffer_mb: i64,
    /// 内存限制（MB，超过后分批写入）。
    #[serde(default = "default_memory_limit_mb")]
    pub memory_limit_mb: i64,
    /// 索引策略："realtime"（实时更新）|"rebuild"（迁移后重建）。
    #[serde(default = "default_index_strategy")]
    pub index_strategy: String,
    /// 启用压缩。
    #[serde(default = "default_true")]
    pub enable_compression: bool,
    /// 启用向量化写入。
    #[serde(default = "default_true")]
    pub enable_vectorized_write: bool,
    /// 启用数据加密。
    #[serde(default)]
    pub enable_encryption: bool,
    /// 启用校验和。
    #[serde(default)]
    pub enable_checksum: bool,
    /// 字段映射规则（空 = 直通，按源列名→目标列名逐对映射）。
    #[serde(default = "default_field_mappings")]
    pub field_mappings: Vec<FieldMapping>,
    /// 创建时间（RFC3339）。
    pub created_at: String,
    /// 开始执行时间。
    #[serde(default)]
    pub started_at: Option<String>,
    /// 完成时间。
    #[serde(default)]
    pub completed_at: Option<String>,
    /// 错误信息（失败时）。
    #[serde(default)]
    pub error_message: Option<String>,
}

pub(crate) fn default_write_mode() -> String {
    "append".to_string()
}
pub(crate) fn default_batch_size() -> i64 {
    10000
}
pub(crate) fn default_parallelism() -> i64 {
    4
}
pub(crate) fn default_buffer_mb() -> i64 {
    64
}
pub(crate) fn default_memory_limit_mb() -> i64 {
    1024
}
pub(crate) fn default_index_strategy() -> String {
    "realtime".to_string()
}
pub(crate) fn default_true() -> bool {
    true
}

/// §十 性能调优配置（从 HTTP 请求体解析，带安全默认值与范围钳制）。
///
/// 统一 `handle_migration_execute` / `handle_import_execute` / `handle_task_create`
/// 三处对 batch_size/parallelism/buffer_mb/memory_limit_mb/index_strategy + 4 个高级
/// 开关的解析逻辑，避免重复代码与不一致默认值。
#[derive(Debug, Clone)]
pub struct TaskPerfConfig {
    pub batch_size: i64,
    pub parallelism: i64,
    pub buffer_mb: i64,
    pub memory_limit_mb: i64,
    pub index_strategy: String,
    pub enable_compression: bool,
    pub enable_vectorized_write: bool,
    pub enable_encryption: bool,
    pub enable_checksum: bool,
}

impl Default for TaskPerfConfig {
    fn default() -> Self {
        Self {
            batch_size: default_batch_size(),
            parallelism: default_parallelism(),
            buffer_mb: default_buffer_mb(),
            memory_limit_mb: default_memory_limit_mb(),
            index_strategy: default_index_strategy(),
            enable_compression: true,
            enable_vectorized_write: true,
            enable_encryption: false,
            enable_checksum: false,
        }
    }
}

impl TaskPerfConfig {
    /// 从 JSON 请求体解析性能调优参数：缺失字段用默认值，非法值钳制到安全范围，
    /// index_strategy 仅接受白名单（防注入）。
    /// 复杂度来自逐字段的解析 + 钳制分支。
    #[allow(clippy::cognitive_complexity)]
    pub fn from_body(body: &serde_json::Value) -> Self {
        let mut cfg = Self::default();
        let Some(obj) = body.as_object() else {
            return cfg;
        };
        if let Some(v) = obj.get("batch_size").and_then(|v| v.as_i64()) {
            cfg.batch_size = v.clamp(1, 1_000_000);
        }
        if let Some(v) = obj.get("parallelism").and_then(|v| v.as_i64()) {
            cfg.parallelism = v.clamp(1, 64);
        }
        if let Some(v) = obj.get("buffer_mb").and_then(|v| v.as_i64()) {
            cfg.buffer_mb = v.clamp(1, 65536);
        }
        if let Some(v) = obj.get("memory_limit_mb").and_then(|v| v.as_i64()) {
            cfg.memory_limit_mb = v.clamp(1, 1_048_576);
        }
        if let Some(v) = obj.get("index_strategy").and_then(|v| v.as_str()) {
            cfg.index_strategy = match v {
                "rebuild" | "realtime" | "none" => v.to_string(),
                _ => default_index_strategy(),
            };
        }
        if let Some(v) = obj.get("enable_compression").and_then(|v| v.as_bool()) {
            cfg.enable_compression = v;
        }
        if let Some(v) = obj.get("enable_vectorized_write").and_then(|v| v.as_bool()) {
            cfg.enable_vectorized_write = v;
        }
        if let Some(v) = obj.get("enable_encryption").and_then(|v| v.as_bool()) {
            cfg.enable_encryption = v;
        }
        if let Some(v) = obj.get("enable_checksum").and_then(|v| v.as_bool()) {
            cfg.enable_checksum = v;
        }
        cfg
    }
}

impl MigrationTask {
    /// 填充 §十 性能调优字段为默认值（用于构造时不想逐字段填写的场景）。
    /// 用法：`MigrationTask { task_id: ..., ..MigrationTask::perf_defaults("...", "...", "...") }`
    pub fn perf_defaults(task_id: &str, source: &str, target: &str) -> Self {
        MigrationTask {
            task_id: task_id.into(),
            name: task_id.into(),
            source: source.into(),
            target: target.into(),
            write_mode: default_write_mode(),
            condition: String::new(),
            status: TaskStatus::Pending,
            rows_processed: 0,
            total_rows: 0,
            rows_skipped: 0,
            last_offset: 0,
            batch_size: default_batch_size(),
            parallelism: default_parallelism(),
            buffer_mb: default_buffer_mb(),
            memory_limit_mb: default_memory_limit_mb(),
            index_strategy: default_index_strategy(),
            enable_compression: true,
            enable_vectorized_write: true,
            enable_encryption: false,
            enable_checksum: false,
            field_mappings: Vec::new(),
            created_at: chrono::Utc::now().to_rfc3339(),
            started_at: None,
            completed_at: None,
            error_message: None,
        }
    }
}

