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
    pub fn to_json(&self) -> String {
        let mut fields_str = String::new();

        // 添加时间戳
        fields_str.push_str(&format!("\"timestamp\":{}", self.timestamp));

        // 添加日志级别
        let level_str = match self.level {
            LogLevel::Debug => "DEBUG",
            LogLevel::Info => "INFO",
            LogLevel::Warn => "WARN",
            LogLevel::Error => "ERROR",
        };
        fields_str.push_str(&format!(",\"level\":\"{}\"", level_str));

        // 添加消息
        fields_str.push_str(&format!(",\"message\":\"{}\"", self.message));

        // 添加额外字段
        for (key, value) in &self.fields {
            fields_str.push_str(&format!(",\"{}\":\"{}\"", key, value));
        }

        format!("{{{}}}", fields_str)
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
}
