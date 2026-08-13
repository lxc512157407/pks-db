//! 结构化日志模块
//!
//! 提供统一的日志格式和分级日志支持

use std::sync::atomic::AtomicU64;
use std::time::{SystemTime, UNIX_EPOCH};

/// 日志级别
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Debug = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
}

impl LogLevel {
    /// 级别名称（大写字符串，用于日志输出）
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
        }
    }
}

/// 结构化日志记录
#[derive(Debug, Clone)]
pub struct LogRecord {
    /// 时间戳（毫秒）
    pub timestamp: u64,
    /// 日志级别
    pub level: LogLevel,
    /// 日志消息
    pub message: String,
    /// 上下文字段
    pub fields: Vec<(String, String)>,
}

impl LogRecord {
    /// 转换为 JSON 字符串
    ///
    /// 复用 `serde_json`（已是项目依赖）的序列化：`Value::String` → JSON 字符串
    /// 自带 RFC 8259 §7 转义，防止含 `"` / `\` / 控制字符的查询内容破坏 JSON 行
    /// （日志注入 → ELK/Loki 解析失败）。原实现裸拼 message/key/value 无转义。
    pub fn to_json(&self) -> String {
        let mut obj = serde_json::Map::new();
        obj.insert("timestamp".into(), serde_json::Value::from(self.timestamp));
        obj.insert(
            "level".into(),
            serde_json::Value::String(self.level.as_str().into()),
        );
        obj.insert(
            "message".into(),
            serde_json::Value::String(self.message.clone()),
        );
        for (key, value) in &self.fields {
            obj.insert(key.clone(), serde_json::Value::String(value.clone()));
        }
        serde_json::Value::Object(obj).to_string()
    }
}

/// 结构化日志器
pub struct StructuredLogger {
    /// 日志序列号
    #[allow(dead_code)]
    log_sequence: AtomicU64,
    /// 最小日志级别
    min_level: LogLevel,
}

impl StructuredLogger {
    /// 创建新的结构化日志器
    pub fn new() -> Self {
        Self {
            log_sequence: AtomicU64::new(0),
            min_level: LogLevel::Info, // 默认只记录 Info 及以上
        }
    }

    /// 设置最小日志级别
    pub fn set_min_level(&mut self, level: LogLevel) {
        self.min_level = level;
    }

    /// 记录日志
    pub fn log(&self, level: LogLevel, message: String, fields: Vec<(String, String)>) {
        if level < self.min_level {
            return;
        }

        let record = LogRecord {
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            level,
            message,
            fields,
        };

        // 简化实现：直接输出到标准错误
        eprintln!("{}", record.to_json());
    }

    /// 记录查询日志
    pub fn log_query(&self, query_type: &str, success: bool, latency_us: u64) {
        let status = if success { "SUCCESS" } else { "ERROR" };
        let latency_ms = latency_us as f64 / 1000.0;

        self.log(
            LogLevel::Info,
            format!("Query executed: {}", query_type),
            vec![
                ("query_type".to_string(), query_type.to_string()),
                ("status".to_string(), status.to_string()),
                ("latency_ms".to_string(), format!("{:.2}", latency_ms)),
            ],
        );
    }

    /// 记录带 trace_id + table 的查询日志（P1 #4：全链路可观测性）。
    ///
    /// - `trace_id`：请求级追踪 ID（来自 `req.trace_id`），用于跨日志行关联同一请求。
    /// - `table`：操作的目标表名。
    /// - `is_slow`：是否为慢查询（超过 `slow_query_threshold_ms`），慢查询以 WARN 级别记录。
    pub fn log_query_with_trace(
        &self,
        query_type: &str,
        success: bool,
        latency_us: u64,
        trace_id: Option<&str>,
        table: &str,
        is_slow: bool,
    ) {
        let status = if success { "SUCCESS" } else { "ERROR" };
        let latency_ms = latency_us as f64 / 1000.0;

        let mut fields = vec![
            ("query_type".to_string(), query_type.to_string()),
            ("status".to_string(), status.to_string()),
            ("latency_ms".to_string(), format!("{:.2}", latency_ms)),
            ("table".to_string(), table.to_string()),
        ];
        if let Some(tid) = trace_id {
            fields.push(("trace_id".to_string(), tid.to_string()));
        }

        let level = if is_slow {
            LogLevel::Warn
        } else {
            LogLevel::Info
        };
        let message = if is_slow {
            format!(
                "Slow query: {} on {} ({:.2}ms)",
                query_type, table, latency_ms
            )
        } else {
            format!("Query executed: {}", query_type)
        };

        self.log(level, message, fields);
    }

    /// 记录缓存访问日志
    pub fn log_cache_access(&self, cache_type: &str, hit: bool) {
        let result = if hit { "HIT" } else { "MISS" };

        self.log(
            LogLevel::Debug,
            format!("Cache access: {}", cache_type),
            vec![
                ("cache_type".to_string(), cache_type.to_string()),
                ("result".to_string(), result.to_string()),
            ],
        );
    }

    /// 记录错误日志
    pub fn log_error(&self, error: String, context: Vec<(String, String)>) {
        self.log(LogLevel::Error, error, context);
    }

    /// 记录警告日志
    pub fn log_warn(&self, warn: String, context: Vec<(String, String)>) {
        self.log(LogLevel::Warn, warn, context);
    }
}

impl Default for StructuredLogger {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_log_record_json() {
        let record = LogRecord {
            timestamp: 1234567890,
            level: LogLevel::Info,
            message: "Test message".to_string(),
            fields: vec![
                ("key1".to_string(), "value1".to_string()),
                ("key2".to_string(), "value2".to_string()),
            ],
        };

        let json = record.to_json();
        assert!(json.contains("\"timestamp\":1234567890"));
        assert!(json.contains("\"level\":\"INFO\""));
        assert!(json.contains("\"message\":\"Test message\""));
    }

    #[test]
    fn test_structured_logger() {
        let mut logger = StructuredLogger::new();
        logger.set_min_level(LogLevel::Debug); // 记录所有级别

        // 测试 Info 日志
        logger.log(
            LogLevel::Info,
            "Test info".to_string(),
            vec![("key".to_string(), "value".to_string())],
        );

        // 测试查询日志
        logger.log_query("SELECT", true, 1000);

        // 测试缓存日志
        logger.log_cache_access("plan_cache", true);
    }

    #[test]
    fn log_query_with_trace_includes_fields() {
        let mut logger = StructuredLogger::new();
        logger.set_min_level(LogLevel::Debug);

        // 正常查询：trace_id + table 应出现在日志中
        logger.log_query_with_trace(
            "SELECT",
            true,
            5_000, // 5ms
            Some("trace-abc-123"),
            "employees",
            false,
        );

        // 慢查询：应以 WARN 级别记录
        logger.log_query_with_trace(
            "SELECT",
            true,
            200_000, // 200ms
            Some("trace-slow-456"),
            "orders",
            true,
        );
    }
}
